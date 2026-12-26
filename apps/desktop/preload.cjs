const { contextBridge, ipcRenderer } = require("electron");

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
  contextBridge.exposeInMainWorld("paseoDesktop", {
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
