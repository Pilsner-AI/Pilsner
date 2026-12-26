const { contextBridge, ipcRenderer } = require("electron");

const desktop = {};
if (process.isMainFrame && process.argv.includes("--pilsner-editor-targets")) {
  desktop.editor = {
    listTargets: input => ipcRenderer.invoke("paseo:editor:listTargets", input),
    openTarget: input => ipcRenderer.invoke("paseo:editor:openTarget", input),
    openDefaultApp: input => ipcRenderer.invoke("paseo:editor:openDefaultApp", input),
  };
}
if (process.isMainFrame && process.argv.includes("--pilsner-navigation")) {
  const channel = "pilsner:navigation:open";
  desktop.events = {
    on(name, handler) {
      if (name !== "open-agent" || typeof handler !== "function") return;
      const listener = (_event, target) => handler(target);
      ipcRenderer.on(channel, listener);
      return () => ipcRenderer.removeListener(channel, listener);
    },
  };
  desktop.agentNavigation = {
    ready: () => ipcRenderer.invoke("pilsner:navigation:ready"),
  };
  desktop.menu = {
    setCapturingShortcut: value => ipcRenderer.invoke("pilsner:menu:capture", value),
    showContextMenu: input => ipcRenderer.invoke("pilsner:menu:context", input),
  };
}

const prefix = "--pilsner-listen=";
const initial = process.argv.find((arg) => arg.startsWith(prefix))?.slice(prefix.length);
if (process.isMainFrame && initial) {
  let listen = ipcRenderer.sendSync("pilsner:desktop:listen") ?? initial;
  let listener;
  ipcRenderer.on("pilsner:desktop:moved", (_event, change) => {
    if (listen !== change.previous) return;
    listen = change.listen;
    listener?.(change);
  });
  contextBridge.exposeInMainWorld("__PASEO_INITIAL_DAEMON_CONNECTION__", { listen });
  contextBridge.exposeInMainWorld("pilsnerLocalHost", {
    current: () => listen,
    onMove: (callback) => { listener = callback; },
    ticket: (target) => target === listen
      ? ipcRenderer.invoke("pilsner:desktop:ticket", target)
      : Promise.resolve(null),
  });
  Object.assign(desktop, {
    browserHostLabel: "Pilsner Desktop",
    browserAutomationCommands: ["list_tabs"],
    browser: {
      profilePartition: "persist:paseo-browser",
      registerAttachedBrowser: input => ipcRenderer.invoke("pilsner:browser:register", input),
      unregisterWorkspaceBrowser: id => ipcRenderer.invoke("pilsner:browser:unregister", id),
      setWorkspaceActiveBrowser: input => ipcRenderer.invoke("pilsner:browser:active", input),
      executeAutomationCommand: (request, context) =>
        ipcRenderer.invoke("pilsner:browser:inventory", request, context),
    },
  });
}

if (process.isMainFrame && Object.keys(desktop).length > 0) {
  contextBridge.exposeInMainWorld("paseoDesktop", desktop);
}

if (
  process.isMainFrame &&
  process.argv.includes("--pilsner-native-projection")
) {
  contextBridge.exposeInMainWorld("pilsnerNativeProjection", {
    version: 1,
    timeline: (json) => ipcRenderer.invoke("pilsner:projection:timeline", json),
    workspace: (json) =>
      ipcRenderer.sendSync("pilsner:projection:workspace", json),
  });
}
