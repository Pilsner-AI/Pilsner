/* Pilsner's local renderer launcher. The inherited Electron integration remains in apps/workspace. */
const { app, BrowserWindow } = require("electron");
const { join } = require("node:path");

app.setName("Pilsner");
app.setPath("userData", join(app.getPath("appData"), "Pilsner"));
app.setAppUserModelId("app.pilsner.desktop");

const renderer = new URL(process.env.PILSNER_DESKTOP_RENDERER ?? "http://127.0.0.1:8081");
if (!["127.0.0.1", "localhost", "[::1]"].includes(renderer.hostname) || renderer.protocol !== "http:" ||
    renderer.username || renderer.password) {
  throw new Error("PILSNER_DESKTOP_RENDERER must be a loopback HTTP URL.");
}

function open() {
  const window = new BrowserWindow({
    title: "Pilsner", width: 1300, height: 870, minWidth: 420, minHeight: 520,
    icon: join(__dirname, "../workspace/packages/desktop/assets/icon.png"),
    webPreferences: { sandbox: true, contextIsolation: true, nodeIntegration: false },
  });
  window.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
  window.webContents.on("will-navigate", (event, destination) => {
    if (new URL(destination).origin !== renderer.origin) event.preventDefault();
  });
  void window.loadURL(renderer.href);
}

void app.whenReady().then(() => {
  open();
  app.on("activate", () => { if (BrowserWindow.getAllWindows().length === 0) open(); });
});
app.on("window-all-closed", () => { if (process.platform !== "darwin") app.quit(); });
