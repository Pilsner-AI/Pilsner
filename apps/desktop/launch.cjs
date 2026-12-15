/* Pilsner's local renderer launcher. The inherited Electron integration remains in apps/workspace. */
const { app, BrowserWindow, ipcMain } = require("electron");
const { installProjection } = require("./projection.cjs");
const { join } = require("node:path");
const { pathToFileURL } = require("node:url");

app.setName("Pilsner");
app.setPath("userData", join(app.getPath("appData"), "Pilsner"));
app.setAppUserModelId("app.pilsner.desktop");

let renderer;
let server;
async function selectRenderer() {
  if (app.isPackaged && !process.env.PILSNER_DESKTOP_RENDERER) {
    const { startWorkspaceServer } = await import(
      pathToFileURL(join(process.resourcesPath, "serve-web.mjs"))
    );
    server = await startWorkspaceServer(
      join(process.resourcesPath, "app-dist")
    );
    return new URL(`http://127.0.0.1:${server.address().port}`);
  }
  const url = new URL(
    process.env.PILSNER_DESKTOP_RENDERER ?? "http://127.0.0.1:8081"
  );
  if (
    !["127.0.0.1", "localhost", "[::1]"].includes(url.hostname) ||
    url.protocol !== "http:" ||
    url.username ||
    url.password
  ) {
    throw new Error("PILSNER_DESKTOP_RENDERER must be a loopback HTTP URL.");
  }
  return url;
}

const registerProjection = installProjection({ app, ipcMain });

function open() {
  const window = new BrowserWindow({
    title: "Pilsner",
    width: 1300,
    height: 870,
    minWidth: 420,
    minHeight: 520,
    icon: app.isPackaged
      ? join(process.resourcesPath, "icon.png")
      : join(__dirname, "../workspace/packages/desktop/assets/icon.png"),
    webPreferences: {
      sandbox: true,
      contextIsolation: true,
      nodeIntegration: false,
      preload: join(__dirname, "preload.cjs"),
      additionalArguments: registerProjection
        ? ["--pilsner-native-projection"]
        : [],
    },
  });
  registerProjection?.(window.webContents, renderer.origin);
  window.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
  window.webContents.on("will-navigate", (event, destination) => {
    if (new URL(destination).origin !== renderer.origin) event.preventDefault();
  });
  void window.loadURL(renderer.href);
}

void app
  .whenReady()
  .then(async () => {
    renderer = await selectRenderer();
    open();
    app.on("activate", () => {
      if (BrowserWindow.getAllWindows().length === 0) open();
    });
  })
  .catch((error) => {
    console.error(error.message);
    app.exit(1);
  });
app.once("before-quit", () => server?.close());
app.on("window-all-closed", () => {
  if (process.platform !== "darwin") app.quit();
});
