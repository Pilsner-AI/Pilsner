const { session, webContents } = require("electron");

const partition = "persist:paseo-browser";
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

function installBrowser(ipc, ownsRenderer, localServerId) {
  const windows = new WeakMap();
  const browserSession = session.fromPartition(partition);
  browserSession.setPermissionCheckHandler(() => false);
  browserSession.setPermissionRequestHandler((_contents, _permission, callback) => callback(false));
  browserSession.on("will-download", event => event.preventDefault());
  function add(contents) {
    const state = { guests: new Set(), tabs: new Map(), active: new Map(), menuBrowser: null };
    windows.set(contents, state);
    contents.on("will-attach-webview", (event, preferences, params) => {
      if (params.partition !== partition || !urlAllowed(params.src)) {
        event.preventDefault();
        return;
      }
      delete params.preload;
      delete params.preloadURL;
      delete preferences.preload;
      delete preferences.preloadURL;
      Object.assign(preferences, {
        sandbox: true, contextIsolation: true, nodeIntegration: false,
        nodeIntegrationInSubFrames: false, nodeIntegrationInWorker: false,
        webviewTag: false, webSecurity: true, allowRunningInsecureContent: false,
      });
    });
    contents.on("did-attach-webview", (_event, guest) => {
      state.guests.add(guest.id);
      guest.setWindowOpenHandler(() => ({ action: "deny" }));
      for (const event of ["will-navigate", "will-redirect", "will-frame-navigate"]) {
        guest.on(event, (e, destination) => {
          if (!urlAllowed(typeof destination === "string" ? destination : e.url)) e.preventDefault();
        });
      }
      const guestId = guest.id;
      guest.once("destroyed", () => {
        state.guests.delete(guestId);
        for (const [id, tab] of state.tabs) if (tab.guestId === guestId) state.tabs.delete(id);
      });
    });
  }
  function stateFor(event) {
    return ownsRenderer(event) ? windows.get(event.sender) : undefined;
  }
  ipc.handle("pilsner:browser:register", (event, input) => {
    const state = stateFor(event);
    if (!state || input?.partition !== partition || input.serverId !== localServerId() ||
      !valid(input.workspaceId, identifier) || !valid(input.browserId, browserId) ||
      !state.guests.has(input.webContentsId) ||
      (state.tabs.size >= 128 && !state.tabs.has(input.browserId))) {
      throw new Error("Browser registration is unavailable.");
    }
    const previous = state.tabs.get(input.browserId);
    if ((previous && previous.workspaceId !== input.workspaceId) ||
      [...state.tabs].some(([id, tab]) => id !== input.browserId && tab.guestId === input.webContentsId)) {
      throw new Error("Browser workspace cannot change.");
    }
    state.tabs.set(input.browserId, { workspaceId: input.workspaceId, guestId: input.webContentsId });
  });
  ipc.handle("pilsner:browser:unregister", (event, id) => {
    if (valid(id, browserId)) stateFor(event)?.tabs.delete(id);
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
