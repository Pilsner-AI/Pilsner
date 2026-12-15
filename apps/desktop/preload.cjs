const { contextBridge, ipcRenderer } = require("electron");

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
