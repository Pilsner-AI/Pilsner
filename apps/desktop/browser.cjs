const { session, webContents } = require("electron");
const { join } = require("node:path");
const { mkdir } = require("node:fs/promises");

const identifier = /^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$/;
const browserId = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
const valid = (value, re) => typeof value === "string" && re.test(value);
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

async function installBrowser(ipc, ownsRenderer, localServerId, userData) {
  const {
    BrowserKeyboard, PaseoBrowserWebviewRegistry, PendingBrowserWindowOpenRequests,
    clearPaseoBrowserProfile, createBrowserProfileCatalog, decideBrowserWindowOpenRequest,
    getPaseoBrowserProfileSessions, listBrowserPartitionDirectories, parseBrowserPartition,
    pruneOrphanedBrowserProfilePartitions,
  } = require("./dist/browser-features.cjs");
  const windows = new WeakMap();
  const sessions = new Map();
  const guestPartitions = new Map();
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
  function allowedPartition(value) {
    const parsed = parseBrowserPartition(value);
    return parsed?.route === "local" &&
      (parsed.profileSlug === "default" || profiles.has(parsed.profileSlug));
  }
  function restrictedSession(value) {
    if (!sessions.has(value)) {
      const isolated = session.fromPartition(value);
      isolated.setPermissionCheckHandler(() => false);
      isolated.setPermissionRequestHandler((_contents, _permission, callback) => callback(false));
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
  function add(contents) {
    const state = { guests: new Set(), tabs: new Map(), active: new Map(), menuBrowser: null };
    windows.set(contents, state);
    const contentsId = contents.id;
    contents.once("destroyed", () => {
      keyboard.detachHost(contentsId);
      registry.unregisterHostWebContents(contentsId);
    });
    contents.on("will-attach-webview", (event, preferences, params) => {
      if (!allowedPartition(params.partition) || !urlAllowed(params.src)) {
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
      guest.setWindowOpenHandler(details => {
        if (!urlAllowed(details.url)) return { action: "deny" };
        const decision = decideBrowserWindowOpenRequest({
          ...details, hasPostBody: Boolean(details.postBody),
        });
        if (decision.kind === "workspace-tab") {
          const browserId = registry.getBrowserIdForWebContents(guestId);
          if (browserId) notifyTab(contents, browserId, decision.url);
          else pendingOpens.add(guestId, decision.url);
        }
        return { action: "deny" };
      });
      for (const event of ["will-navigate", "will-redirect", "will-frame-navigate"]) {
        guest.on(event, (e, destination) => {
          if (!urlAllowed(typeof destination === "string" ? destination : e.url)) e.preventDefault();
        });
      }
      guest.once("destroyed", () => {
        state.guests.delete(guestId);
        guestPartitions.delete(guestId);
        registry.unregisterWebContents(guestId);
        pendingOpens.delete(guestId);
        for (const [id, tab] of state.tabs) if (tab.guestId === guestId) state.tabs.delete(id);
      });
    });
  }
  function stateFor(event) {
    return ownsRenderer(event) ? windows.get(event.sender) : undefined;
  }
  ipc.handle("pilsner:browser:register", (event, input) => {
    const state = stateFor(event);
    if (!state || !allowedPartition(input?.partition) || input.serverId !== localServerId() ||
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
      registry.unregisterWebContents(tab.guestId);
      state.tabs.delete(id);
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
      await clearProfile(input.slug, true);
    }
    return result;
  });
  ipc.handle("pilsner:browser:active", (event, input) => {
    const state = stateFor(event);
    if (!state || input?.serverId !== localServerId() || !valid(input.workspaceId, identifier)) return;
    if (input.browserId === null) {
      state.active.delete(input.workspaceId);
      state.menuBrowser = null;
    } else if (valid(input.browserId, browserId) &&
        (!state.tabs.has(input.browserId) || state.tabs.get(input.browserId).workspaceId === input.workspaceId)) {
      state.active.set(input.workspaceId, input.browserId);
      state.menuBrowser = { id: input.browserId, workspaceId: input.workspaceId };
    }
  });
  ipc.handle("pilsner:browser:inventory", (event, request, context) => {
    const state = stateFor(event);
    const requestId = request?.requestId;
    const workspaceId = request?.workspaceId;
    if (!state || context?.serverId !== localServerId() || !valid(requestId, identifier) ||
      !valid(workspaceId, identifier) || request.command?.command !== "list_tabs") {
      return { requestId, ok: false, error: { code: "browser_denied", message: "Browser inventory is unavailable." } };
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
  return add;
}

module.exports = { installBrowser };
