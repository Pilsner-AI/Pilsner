const { app, BrowserWindow, clipboard, Menu } = require("electron");

function installMenu(ipcMain, { openWindow, openEnterpriseSetup, activeBrowser, trustedFrame }) {
  const capturing = new WeakSet();
  let lastFocused;
  const focused = () => BrowserWindow.getFocusedWindow() ??
    (lastFocused && !lastFocused.isDestroyed() ? lastFocused : null);
  const forWindow = action => (_item, window) => {
    const target = window instanceof BrowserWindow ? window : focused();
    if (target && !target.isDestroyed()) action(target);
  };
  const reload = force => forWindow(window => {
    const guest = activeBrowser(window.webContents);
    const contents = guest ?? window.webContents;
    if (force) contents.reloadIgnoringCache();
    else if (guest?.isLoadingMainFrame()) guest.stop();
    else contents.reload();
  });
  function refresh() {
    const isMac = process.platform === "darwin";
    const enabled = !capturing.has(focused()?.webContents);
    const zoom = (label, id, accelerator, change) => ({
      label, id, accelerator, enabled,
      click: forWindow(({ webContents }) => webContents.setZoomLevel(change(webContents.getZoomLevel()))),
    });
    Menu.setApplicationMenu(Menu.buildFromTemplate([
      ...(isMac ? [{ role: "appMenu" }] : []),
      { label: isMac ? "File" : "&File", submenu: [
        { label: "New Window", id: "new-window", accelerator: "CmdOrCtrl+Shift+N", click: openWindow },
        ...(openEnterpriseSetup ? [
          { label: "Enterprise Setup...", id: "enterprise-setup", accelerator: "CmdOrCtrl+Alt+E",
            enabled, click: openEnterpriseSetup },
        ] : []),
        { role: "close" },
      ] },
      { role: "editMenu" },
      { label: "View", submenu: [
        zoom("Zoom In", "zoom-in", "CmdOrCtrl+=", level => level + 0.5),
        zoom("Zoom Out", "zoom-out", "CmdOrCtrl+-", level => level - 0.5),
        zoom("Actual Size", "zoom-reset", "CmdOrCtrl+0", () => 0),
        { type: "separator" },
        { label: "Reload", id: "reload", accelerator: "CmdOrCtrl+R", click: reload(false) },
        { label: "Force Reload", id: "force-reload", accelerator: "CmdOrCtrl+Shift+R", click: reload(true) },
        { role: "toggleDevTools" },
        { type: "separator" },
        { role: "togglefullscreen" },
      ] },
      { role: "windowMenu" },
    ]));
  }
  ipcMain.handle("pilsner:menu:capture", (event, value) => {
    if (!trustedFrame(event) || typeof value !== "boolean") return;
    if (!BrowserWindow.getFocusedWindow()) lastFocused = BrowserWindow.fromWebContents(event.sender);
    if (value) capturing.add(event.sender);
    else capturing.delete(event.sender);
    refresh();
  });
  ipcMain.handle("pilsner:menu:context", (event, input) => {
    if (!trustedFrame(event) || input?.kind !== "terminal") return;
    const window = BrowserWindow.fromWebContents(event.sender);
    if (!window) return;
    const selection = typeof input.selectionText === "string" &&
      input.selectionText.length <= 1024 * 1024 ? input.selectionText : "";
    Menu.buildFromTemplate([
      { label: "Copy", id: "terminal-copy", enabled: selection.length > 0, click: () => {
        if (!window.isDestroyed() && trustedFrame(event)) clipboard.writeText(selection);
      } },
      { label: "Paste", id: "terminal-paste", click: () => {
        if (!window.isDestroyed() && trustedFrame(event)) window.webContents.paste();
      } },
    ]).popup({ window });
  });
  app.on("browser-window-focus", (_event, window) => {
    lastFocused = window;
    refresh();
  });
  refresh();
  return contents => {
    const clear = () => {
      if (capturing.delete(contents)) refresh();
    };
    contents.on("did-navigate", clear);
    contents.on("render-process-gone", clear);
    contents.on("destroyed", clear);
  };
}

module.exports = { installMenu };
