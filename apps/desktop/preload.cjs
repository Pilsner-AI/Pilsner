const { contextBridge, ipcRenderer } = require("electron");

const prefix = "--pilsner-listen=";
const listen = process.argv.find((arg) => arg.startsWith(prefix))?.slice(prefix.length);
if (process.isMainFrame && listen) {
  contextBridge.exposeInMainWorld("__PASEO_INITIAL_DAEMON_CONNECTION__", { listen });
  contextBridge.exposeInMainWorld("pilsnerLocalHost", {
    listen,
    ticket: (target) => target === listen
      ? ipcRenderer.invoke("pilsner:desktop:ticket", target)
      : Promise.resolve(null),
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
