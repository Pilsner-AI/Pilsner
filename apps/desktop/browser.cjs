const { BrowserWindow, ClipboardItem, clipboard, dialog, nativeImage, session, webContents } = require("electron");
const { join } = require("node:path");
const { mkdir } = require("node:fs/promises");
const { installBrowserProxy } = require("./browser-proxy.cjs");
const { showLinuxPasskeyPicker } = require("./browser-passkey-picker.cjs");
const { installBrowserPasskeyChooser } = require("./browser-passkeys.cjs");

const identifier = /^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$/;
const browserId = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
const valid = (value, re) => typeof value === "string" && re.test(value);
const CAPTURE_EDGE = 4096;
const CAPTURE_PIXELS = 4194304;
// Base64 and the response envelope must fit the daemon's 256 KiB frame cap.
const AUTOMATION_PNG_BYTES = 180 * 1024;
const validSize = (width, height) => width > 0 && height > 0 &&
  width <= CAPTURE_EDGE && height <= CAPTURE_EDGE && width * height <= CAPTURE_PIXELS;
function urlAllowed(value) {
  if (value === "about:blank") return true;
  try {
    const url = new URL(value);
    return (url.protocol === "http:" || url.protocol === "https:") &&
      !url.username && !url.password;
  } catch {
    return false;
  }
}

async function installBrowser(ipc, ownsRenderer, endpoint, userData) {
  const {
    BrowserAutomationExecuteRequestSchema, BrowserKeyboard, BrowserSnapshotEngine,
    PaseoBrowserWebviewRegistry, PendingBrowserWindowOpenRequests,
    buildBrowserPopupWebPreferences, clearPaseoBrowserProfile, createBrowserProfileCatalog,
    guideForWindow, createBrowserCaptureService, decideBrowserWindowOpenRequest, installBrowserWebviewSessionPermissions,
    createScopedBrowserClick, executeAutomationCommand, getPaseoBrowserProfileSessions, guardHostPointerFocus,
    listBrowserPartitionDirectories, parseBrowserPartition,
    pruneOrphanedBrowserProfilePartitions,
  } = require("./dist/browser-features.cjs");
  const windows = new WeakMap();
  const sessions = new Map();
  const guestPartitions = new Map();
  const guestOwners = new Map();
  const guestDocumentVersions = new WeakMap();
  const snapshotsInFlight = new WeakSet();
  const localServerId = () => endpoint()?.serverId;
  const automationEnabled = process.env.PILSNER_DESKTOP_BROWSER_AUTOMATION === "1";
  const actionsEnabled = automationEnabled && process.env.PILSNER_DESKTOP_BROWSER_ACTIONS === "1";
  const capturesInFlight = new WeakSet();
  const registry = new PaseoBrowserWebviewRegistry();
  const keyboard = new BrowserKeyboard(registry);
  const pendingOpens = new PendingBrowserWindowOpenRequests();
  await mkdir(userData, { recursive: true });
  const catalog = createBrowserProfileCatalog(userData);
  const profiles = new Set();
  try {
    for (const profile of await catalog.list()) profiles.add(profile.slug);
    await pruneOrphanedBrowserProfilePartitions(userData, profiles);
  } catch (error) {
    console.warn("Could not read browser profiles:", error.message);
  }
  keyboard.registerIpc(ownsRenderer);
  const profileAllowed = slug => slug === "default" || profiles.has(slug);
  const proxy = installBrowserProxy(ipc, {
    ownsRenderer, endpoint, profileAllowed,
    releaseGuests(owner) {
      for (const [id, partitionName] of guestPartitions) {
        if (guestOwners.get(id) === owner && parseBrowserPartition(partitionName)?.route === "host") {
          webContents.fromId(id)?.close();
        }
      }
    },
  });
  function allowedPartition(value, owner) {
    const parsed = parseBrowserPartition(value);
    return parsed && profileAllowed(parsed.profileSlug) &&
      (parsed.route === "local" || proxy.allows(owner, value));
  }
  function restrictedSession(value) {
    if (!sessions.has(value)) {
      const isolated = session.fromPartition(value);
      installBrowserWebviewSessionPermissions(isolated);
      installBrowserPasskeyChooser(isolated, {
        showMessageBox: (window, options) => dialog.showMessageBox(window, options),
        showPicker: process.platform === "linux" ? showLinuxPasskeyPicker : undefined,
        resolveRequest(frame, requireFocus) {
          if (parseBrowserPartition(value)?.route !== "local" || !frame || frame.detached || frame.parent) return null;
          const contents = webContents.fromFrame(frame);
          if (!contents || contents.isDestroyed() || (requireFocus && !contents.isFocused()) ||
              contents.session !== isolated || contents.mainFrame !== frame ||
              guestPartitions.get(contents.id) !== value) return null;
          const owner = guestOwners.get(contents.id);
          if (!owner || owner.isDestroyed() || !allowedPartition(value, owner)) return null;
          const window = BrowserWindow.fromWebContents(contents) ?? BrowserWindow.fromWebContents(owner);
          return window && !window.isDestroyed() && (!requireFocus || window.isFocused()) ? { contents, window } : null;
        },
      });
      if (parseBrowserPartition(value)?.route === "host") {
        isolated.webRequest.onBeforeRequest((details, callback) => {
          try {
            const url = new URL(details.url);
            const numeric = url.hostname === "127.0.0.1" || url.hostname === "[::1]";
            callback({ cancel: !numeric || !urlAllowed(details.url) });
          } catch { callback({ cancel: true }); }
        });
      }
      isolated.on("will-download", event => event.preventDefault());
      sessions.set(value, isolated);
    }
    return sessions.get(value);
  }
  function notifyTab(contents, sourceBrowserId, url) {
    if (!contents.isDestroyed() && urlAllowed(url)) {
      contents.send("paseo:event:browser-new-tab-request", { sourceBrowserId, url });
    }
  }
  function attachWindowPolicy(contents, { sourceId, owner, state, partitionName }) {
    for (const event of ["will-navigate", "will-redirect", "will-frame-navigate"]) {
      contents.on(event, (details, destination) => {
        if (!urlAllowed(typeof destination === "string" ? destination : details.url)) {
          details.preventDefault();
        }
      });
    }
    contents.setWindowOpenHandler(details => {
      if (!urlAllowed(details.url) || owner.isDestroyed() || !allowedPartition(partitionName, owner)) {
        return { action: "deny" };
      }
      const decision = decideBrowserWindowOpenRequest({
        ...details, hasPostBody: details.postBody != null,
      });
      const browserId = registry.getBrowserIdForWebContents(sourceId);
      if (decision.kind === "workspace-tab") {
        if (browserId) notifyTab(owner, browserId, decision.url);
        else pendingOpens.add(sourceId, decision.url);
      } else if (decision.kind === "popup" && browserId && state.popups.size < 8) {
        const parent = BrowserWindow.fromWebContents(owner);
        if (parent && !parent.isDestroyed()) {
          return {
            action: "allow",
            overrideBrowserWindowOptions: {
              parent, autoHideMenuBar: true,
              webPreferences: buildBrowserPopupWebPreferences(contents.session),
            },
          };
        }
      }
      return { action: "deny" };
    });
    contents.on("did-create-window", popup => {
      if (owner.isDestroyed() || !allowedPartition(partitionName, owner)) {
        popup.destroy();
        return;
      }
      const popupId = popup.webContents.id;
      state.popups.add(popup);
      guestPartitions.set(popupId, partitionName);
      guestOwners.set(popupId, owner);
      if (parseBrowserPartition(partitionName)?.route === "host") {
        popup.webContents.setWebRTCIPHandlingPolicy("disable_non_proxied_udp");
      }
      popup.once("closed", () => {
        state.popups.delete(popup);
        guestPartitions.delete(popupId);
        guestOwners.delete(popupId);
      });
      attachWindowPolicy(popup.webContents, { sourceId, owner, state, partitionName });
    });
  }
  function add(contents) {
    const state = {
      guests: new Set(), popups: new Set(), tabs: new Map(), active: new Map(), menuBrowser: null,
      snapshots: automationEnabled ? new BrowserSnapshotEngine() : null, selectionVersion: 0,
      clickSnapshot: null, clickInFlight: false, guide: guideForWindow(),
    };
    windows.set(contents, state);
    const contentsId = contents.id;
    contents.once("destroyed", () => {
      state.guide.stop();
      keyboard.detachHost(contentsId);
      registry.unregisterHostWebContents(contentsId);
      for (const popup of state.popups) if (!popup.isDestroyed()) popup.destroy();
    });
    contents.on("will-attach-webview", (event, preferences, params) => {
      if (!allowedPartition(params.partition, contents) || !urlAllowed(params.src)) {
        event.preventDefault();
        return;
      }
      delete params.preload;
      delete params.preloadURL;
      delete preferences.preload;
      delete preferences.preloadURL;
      restrictedSession(params.partition);
      Object.assign(preferences, {
        sandbox: true, contextIsolation: true, nodeIntegration: false,
        nodeIntegrationInSubFrames: false, nodeIntegrationInWorker: false,
        webviewTag: false, webSecurity: true, allowRunningInsecureContent: false,
        preload: join(__dirname, "dist/browser-guest.cjs"),
      });
    });
    contents.on("did-attach-webview", (_event, guest) => {
      state.guests.add(guest.id);
      const guestId = guest.id;
      const matching = [...sessions].find(([, candidate]) => candidate === guest.session);
      if (!matching) {
        guest.close();
        return;
      }
      guestPartitions.set(guestId, matching[0]);
      guestOwners.set(guestId, contents);
      const invalidateClickSnapshot = () => {
        if (state.clickSnapshot?.guest === guest) state.clickSnapshot = null;
      };
      guest.on("did-start-navigation", details => {
        invalidateClickSnapshot();
        if (details.isMainFrame) {
          state.guide.guestClosed(guest);
          guestDocumentVersions.set(guest, (guestDocumentVersions.get(guest) ?? 0) + 1);
        }
      });
      if (parseBrowserPartition(matching[0])?.route === "host") {
        guest.setWebRTCIPHandlingPolicy("disable_non_proxied_udp");
      }
      attachWindowPolicy(guest, { sourceId: guestId, owner: contents, state, partitionName: matching[0] });
      guest.once("destroyed", () => {
        state.guide.guestClosed(guest);
        invalidateClickSnapshot();
        state.guests.delete(guestId);
        guestPartitions.delete(guestId);
        guestOwners.delete(guestId);
        registry.unregisterWebContents(guestId);
        pendingOpens.delete(guestId);
        for (const [id, tab] of state.tabs) if (tab.guestId === guestId) {
          state.tabs.delete(id);
          state.snapshots?.clearBrowser(id);
        }
      });
    });
  }
  function stateFor(event) {
    return ownsRenderer(event) ? windows.get(event.sender) : undefined;
  }
  function captureGuest(state, id) {
    const tab = valid(id, browserId) && state?.tabs.get(id);
    const selected = state?.menuBrowser;
    if (!tab || selected?.id !== id || tab.workspaceId !== selected.workspaceId) return null;
    const guest = webContents.fromId(tab.guestId);
    return guest && !guest.isDestroyed() ? guest : null;
  }
  const capture = createBrowserCaptureService({
    findGuest(id, ownerId) {
      const owner = webContents.fromId(ownerId);
      return owner ? captureGuest(windows.get(owner), id) : null;
    },
    decodeImage(value) {
      const prefix = "data:image/png;base64,";
      if (!value.startsWith(prefix) || value.length > 8388608) return nativeImage.createEmpty();
      const png = Buffer.from(value.slice(prefix.length), "base64");
      if (png.length < 24 || png.subarray(0, 8).toString("hex") !== "89504e470d0a1a0a" ||
          png.subarray(12, 16).toString("ascii") !== "IHDR" ||
          !validSize(png.readUInt32BE(16), png.readUInt32BE(20))) return nativeImage.createEmpty();
      return nativeImage.createFromBuffer(png);
    },
    clipboard: {
      async write({ text, image }) {
        const item = {};
        if (text) item["text/plain"] = text;
        if (image) item["image/png"] = new Blob([image.toPNG()], { type: "image/png" });
        await clipboard.write([new ClipboardItem(item)]);
      },
    },
    warn(kind) { console.warn("Browser capture:", kind); },
  });
  ipc.handle("pilsner:browser:guide", (event, id, category, generation) => {
    const state = stateFor(event);
    if (!state || !valid(id, browserId)) return null;
    if (category === null) {
      state.guide.stop(id);
      return null;
    }
    if (typeof category !== "string" || (generation !== undefined && !valid(generation, browserId))) return null;
    const guest = captureGuest(state, id);
    const workspaceId = state.tabs.get(id)?.workspaceId;
    const version = guest && guestDocumentVersions.get(guest);
    const selection = state.selectionVersion;
    const current = () => {
      const serverId = localServerId();
      if (!serverId || !workspaceId || stateFor(event) !== state ||
          state.selectionVersion !== selection || !guest || guest.isDestroyed() ||
          captureGuest(state, id) !== guest || state.active.get(workspaceId) !== id ||
          guestOwners.get(guest.id) !== event.sender ||
          parseBrowserPartition(guestPartitions.get(guest.id))?.route !== "local" ||
          guestDocumentVersions.get(guest) !== version || guest.isLoadingMainFrame()) return false;
      try {
        const url = guest.getURL();
        return url !== "about:blank" && urlAllowed(url) &&
          new URL(event.senderFrame.url).pathname.replace(/\/$/, "") ===
            "/h/" + serverId + "/workspace/" + workspaceId;
      } catch { return false; }
    };
    return state.guide.show(id, guest, category, current, generation);
  });
  ipc.handle("pilsner:browser:guide-target", (event, id, generation, index, action) => {
    const state = stateFor(event);
    if (!state || !valid(id, browserId) || !valid(generation, browserId)) return false;
    const foreground = () => {
      const window = BrowserWindow.fromWebContents(event.sender);
      return stateFor(event) === state && window && !window.isDestroyed() && window.isFocused();
    };
    return state.guide.target(id, generation, index, action, foreground);
  });
  ipc.handle("pilsner:browser:capture-element", async (event, id, rect) => {
    const guest = captureGuest(stateFor(event), id);
    if (!guest || !rect || ![rect.x, rect.y, rect.width, rect.height].every(Number.isFinite)) return null;
    const zoom = guest.getZoomFactor();
    if (!validSize(Math.round(rect.width * zoom), Math.round(rect.height * zoom)) ||
        rect.x < 0 || rect.y < 0 || rect.x * zoom > CAPTURE_EDGE || rect.y * zoom > CAPTURE_EDGE) return null;
    const screenshot = await capture.capture({ browserId: id, hostWebContentsId: event.sender.id, rect });
    return captureGuest(stateFor(event), id) === guest ? screenshot : null;
  });
  ipc.handle("pilsner:browser:copy-element", (event, input) => {
    if (!stateFor(event) || !input || typeof input !== "object") return false;
    const text = typeof input.text === "string" && input.text.length <= 1048576 ? input.text : undefined;
    const imageDataUrl = typeof input.imageDataUrl === "string" && input.imageDataUrl.length <= 8388608
      ? input.imageDataUrl : undefined;
    return capture.copy({ text, imageDataUrl });
  });
  ipc.handle("pilsner:browser:register", (event, input) => {
    const state = stateFor(event);
    if (!state || !allowedPartition(input?.partition, event.sender) || input.serverId !== localServerId() ||
      !valid(input.workspaceId, identifier) || !valid(input.browserId, browserId) ||
      !state.guests.has(input.webContentsId) || guestPartitions.get(input.webContentsId) !== input.partition ||
      (state.tabs.size >= 128 && !state.tabs.has(input.browserId))) {
      throw new Error("Browser registration is unavailable.");
    }
    const previous = state.tabs.get(input.browserId);
    const scope = registry.getScope(input.browserId);
    if ((previous && previous.workspaceId !== input.workspaceId) ||
        (scope && (scope.workspaceId !== input.workspaceId || scope.serverId !== input.serverId)) ||
      [...state.tabs].some(([id, tab]) => id !== input.browserId && tab.guestId === input.webContentsId)) {
      throw new Error("Browser workspace cannot change.");
    }
    if (previous && previous.guestId !== input.webContentsId) state.guide.stop(input.browserId);
    state.tabs.set(input.browserId, { workspaceId: input.workspaceId, guestId: input.webContentsId });
    registry.registerWebContents({
      browserId: input.browserId, hostWebContentsId: event.sender.id, webContentsId: input.webContentsId,
    });
    registry.registerWorkspace(input);
    const guest = webContents.fromId(input.webContentsId);
    if (guest) keyboard.attach({ contents: guest, hostContents: event.sender });
    for (const url of pendingOpens.take(input.webContentsId)) notifyTab(event.sender, input.browserId, url);
  });
  ipc.handle("pilsner:browser:unregister", (event, id) => {
    if (!valid(id, browserId)) return;
    const state = stateFor(event);
    const tab = state?.tabs.get(id);
    if (tab) {
      state.guide.stop(id);
      registry.unregisterWebContents(tab.guestId);
      state.tabs.delete(id);
      state.snapshots?.clearBrowser(id);
      if (state.active.get(tab.workspaceId) === id) state.active.delete(tab.workspaceId);
      if (state.menuBrowser?.id === id) {
        state.menuBrowser = null;
        state.selectionVersion++;
      }
      if (state.clickSnapshot?.guest.id === tab.guestId) state.clickSnapshot = null;
    }
  });
  ipc.handle("pilsner:browser:focus", (event, id) => {
    const tab = valid(id, browserId) ? stateFor(event)?.tabs.get(id) : null;
    const guest = tab && webContents.fromId(tab.guestId);
    if (!guest || guest.isDestroyed()) return false;
    guest.focus();
    return true;
  });
  ipc.handle("pilsner:browser:profiles", event => {
    if (!stateFor(event)) return [];
    return catalog.list();
  });
  ipc.handle("pilsner:browser:create-profile", async (event, input) => {
    if (!stateFor(event) || profiles.size >= 64) return { ok: false, code: "invalid" };
    const result = await catalog.create(input);
    if (result.ok) profiles.add(result.profile.slug);
    return result;
  });
  ipc.handle("pilsner:browser:rename-profile", (event, input) =>
    stateFor(event) ? catalog.rename(input) : { ok: false, code: "invalid" });
  async function clearProfile(slug, closeGuests = false) {
    const profileSessions = getPaseoBrowserProfileSessions(
      session, await listBrowserPartitionDirectories(userData),
      { slug, liveSessions: sessions.values() },
    );
    const guests = [...guestPartitions].filter(([, name]) =>
      slug === undefined || parseBrowserPartition(name)?.profileSlug === slug)
      .map(([id]) => webContents.fromId(id)).filter(Boolean);
    if (closeGuests) for (const guest of guests) guest.close();
    await clearPaseoBrowserProfile({
      profileSessions, listGuests: () => closeGuests ? [] : guests,
      logReloadError: (_id, error) => console.warn("Could not reload browser:", error.message),
    });
  }
  ipc.handle("pilsner:browser:clear-profile", (event, input) => {
    if (!stateFor(event)) return;
    const slug = input?.slug;
    if (slug === undefined || slug === "default" || profiles.has(slug)) return clearProfile(slug);
  });
  ipc.handle("pilsner:browser:remove-profile", async (event, input) => {
    if (!stateFor(event)) return { ok: false, code: "invalid" };
    const result = await catalog.remove(input);
    if (result.ok) {
      profiles.delete(input.slug);
      proxy.releaseProfile(input.slug);
      await clearProfile(input.slug, true);
    }
    return result;
  });
  ipc.handle("pilsner:browser:active", (event, input) => {
    const state = stateFor(event);
    if (!state || input?.serverId !== localServerId() || !valid(input.workspaceId, identifier)) return;
    if (input.browserId === null) {
      state.active.delete(input.workspaceId);
      if (state.menuBrowser) {
        state.guide.stop();
        state.selectionVersion++;
      }
      state.menuBrowser = null;
    } else if (valid(input.browserId, browserId) &&
        (!state.tabs.has(input.browserId) || state.tabs.get(input.browserId).workspaceId === input.workspaceId)) {
      state.active.set(input.workspaceId, input.browserId);
      if (state.menuBrowser?.workspaceId !== input.workspaceId || state.menuBrowser?.id !== input.browserId) {
        state.guide.stop();
        state.selectionVersion++;
      }
      state.menuBrowser = { id: input.browserId, workspaceId: input.workspaceId };
    }
  });
  ipc.handle("pilsner:browser:inventory", async (event, request, context) => {
    const state = stateFor(event);
    const requestId = request?.requestId;
    const workspaceId = request?.workspaceId;
    const failure = (code, message) => ({ requestId, ok: false, error: { code, message } });
    const serverId = localServerId();
    if (!state || !serverId || context?.serverId !== serverId || !valid(requestId, identifier) ||
      !valid(workspaceId, identifier)) {
      return failure("browser_denied", "Browser automation is unavailable.");
    }
    const command = request.command?.command;
    if (command !== "list_tabs") {
      if (!automationEnabled || !["snapshot", "wait", "screenshot", "click"].includes(command) ||
          (command === "click" && !actionsEnabled)) {
        return failure("browser_unsupported", "This browser command is unavailable.");
      }
      const parsed = BrowserAutomationExecuteRequestSchema.safeParse(request);
      if (!parsed.success) return failure("browser_denied", "Invalid browser request.");
      const args = parsed.data.command.args;
      if (command === "screenshot" && args.fullPage) {
        return failure("browser_unsupported", "Only a viewport screenshot is available.");
      }
      const id = args.browserId;
      if (!valid(id, browserId) || (command === "wait" &&
          ((args.text?.length ?? args.url?.length ?? 0) > 512 || (args.timeoutMs ?? 0) > 5000)) ||
          (command === "click" && (args.ref.length > 12 || args.button !== "left" ||
            args.doubleClick || args.modifiers.length > 0))) {
        return failure("browser_denied", "Invalid browser arguments.");
      }
      const selectionVersion = state.selectionVersion;
      const workspacePath = `/h/${serverId}/workspace/${workspaceId}`;
      const selected = () => {
        if (stateFor(event) !== state || localServerId() !== serverId ||
            state.selectionVersion !== selectionVersion ||
            state.menuBrowser?.workspaceId !== workspaceId || state.menuBrowser.id !== id ||
            state.active.get(workspaceId) !== id) return null;
        const pathname = new URL(event.senderFrame.url).pathname.replace(/\/$/, "");
        if (pathname !== workspacePath) return null;
        const tab = state.tabs.get(id);
        const guest = captureGuest(state, id);
        return guest && guestOwners.get(tab.guestId) === event.sender &&
          parseBrowserPartition(guestPartitions.get(tab.guestId))?.route === "local" &&
          urlAllowed(guest.getURL()) ? guest : null;
      };
      const guest = selected();
      if (!guest) return failure("browser_tab_not_found", "Select the browser tab in its workspace first.");
      if (command === "screenshot") {
        const noFrame = () => failure("screenshot_no_frame", "No viewport image fits the capture limits.");
        if (guest.isLoadingMainFrame() || capturesInFlight.has(guest)) return noFrame();
        const url = guest.getURL();
        let navigated = false;
        const invalidate = () => { navigated = true; };
        capturesInFlight.add(guest);
        guest.on("did-start-navigation", invalidate);
        try {
          const image = await guest.capturePage();
          if (selected() !== guest || navigated || guest.getURL() !== url) {
            return failure("browser_tab_not_found", "The browser selection changed.");
          }
          const { width, height } = image.getSize(1);
          if (image.isEmpty() || !validSize(width, height)) return noFrame();
          // Encode the same scale as getSize so the PNG header matches the result.
          const data = image.toPNG({ scaleFactor: 1 });
          if (data.length === 0 || data.length > AUTOMATION_PNG_BYTES) return noFrame();
          return { requestId, ok: true, result: { command, browserId: id,
            mimeType: "image/png", dataBase64: data.toString("base64"), width, height } };
        } catch {
          if (selected() !== guest || navigated) {
            return failure("browser_tab_not_found", "The browser selection changed.");
          }
          return noFrame();
        } finally {
          guest.removeListener("did-start-navigation", invalidate);
          capturesInFlight.delete(guest);
        }
      }
      const documentVersion = guestDocumentVersions.get(guest);
      const sameDocument = () => guestDocumentVersions.get(guest) === documentVersion &&
        !guest.isLoadingMainFrame();
      const clickSnapshot = state.clickSnapshot;
      const activeWindow = () => BrowserWindow.fromWebContents(event.sender)?.isFocused();
      if (command === "snapshot") {
        if (state.clickInFlight || snapshotsInFlight.has(guest)) {
          return failure("browser_denied", "Browser input or observation is in progress.");
        }
        if (!sameDocument()) return failure("browser_tab_not_found", "The browser document is changing.");
        snapshotsInFlight.add(guest);
        state.clickSnapshot = null;
      }
      if (command === "click") {
        if (state.clickInFlight || !activeWindow()) return failure("browser_denied", "The browser window cannot receive input.");
        if (!clickSnapshot || clickSnapshot.guest !== guest || clickSnapshot.selectionVersion !== selectionVersion) {
          return failure("browser_stale_ref", "Take a fresh browser snapshot before clicking.");
        }
        state.clickInFlight = true;
      }
      const current = () => selected() === guest && (command !== "click" ||
        (activeWindow() && state.clickSnapshot === clickSnapshot));
      const click = command === "click" ? createScopedBrowserClick(guest, current) : null;
      const scope = { serverId, workspaceId };
      const selectedRegistry = {
        getBrowserScope: target => target === id ? scope : null,
        getTabContents: target => target === id ? {
          getURL: () => {
            if (!current()) throw new Error("The browser selection changed.");
            return guest.getURL();
          },
          getTitle: () => guest.getTitle(),
          isDestroyed: () => guest.isDestroyed(),
          executeJavaScript: code => {
            if (!current()) throw new Error("The browser selection changed.");
            const bounded = command === "wait" ? "document.body?.innerText.slice(0, 1048576) ?? ''" : code;
            return guest.executeJavaScriptInIsolatedWorld(1041, [{ code: bounded }]);
          },
          ...(click ? {
            guardPointerFocus: () => guardHostPointerFocus({
              hostContents: event.sender, browserId: id,
              authorize: acknowledged => current() && stateFor(acknowledged) === state,
            }),
            sendDebugCommand: click.sendDebugCommand,
            captureDialogs: click.captureDialogs,
          } : {}),
        } : null,
      };
      try {
        const response = await executeAutomationCommand(parsed.data, selectedRegistry,
          { serverId, uploadRoot: null }, { snapshotEngine: state.snapshots });
        if (selected() === guest && (command !== "snapshot" || sameDocument())) {
          if (command === "snapshot" && response.ok) state.clickSnapshot = { guest, selectionVersion };
          return response;
        }
      } catch {
        state.snapshots.clearBrowser(id);
        if (selected() === guest) return failure("browser_unknown_error", "The browser tab did not answer.");
      } finally {
        if (command === "snapshot") snapshotsInFlight.delete(guest);
        if (click) {
          state.clickInFlight = false;
          state.clickSnapshot = null;
          click.close();
        }
      }
      state.snapshots.clearBrowser(id);
      return failure("browser_tab_not_found", "The browser selection changed.");
    }
    const tabs = [];
    for (const [id, tab] of state.tabs) {
      if (tab.workspaceId !== workspaceId) continue;
      const guest = webContents.fromId(tab.guestId);
      if (!guest || guest.isDestroyed()) continue;
      const url = guest.getURL();
      if (!urlAllowed(url)) continue;
      tabs.push({ browserId: id, workspaceId, url, title: guest.getTitle(),
        isLoading: guest.isLoading(), isActive: state.active.get(workspaceId) === id });
    }
    return { requestId, ok: true, result: { command: "list_tabs", tabs } };
  });
  add.activeBrowser = contents => {
    const state = windows.get(contents);
    const selection = state?.menuBrowser;
    const tab = selection && state.tabs.get(selection.id);
    const guest = tab && tab.workspaceId === selection.workspaceId ? webContents.fromId(tab.guestId) : null;
    return guest && !guest.isDestroyed() ? guest : null;
  };
  add.proxy = proxy;
  return add;
}

module.exports = { installBrowser };
