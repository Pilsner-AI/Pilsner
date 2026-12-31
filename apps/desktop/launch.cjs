/* Pilsner's local renderer launcher. The inherited Electron integration remains in apps/workspace. */
const { app, BrowserWindow, dialog, ipcMain, powerMonitor, protocol, screen, session, shell } = require("electron");
const { createAppLog } = require("./app-log.cjs");
const { installProjection } = require("./projection.cjs");
const { installBrowser } = require("./browser.cjs");
const { installMenu } = require("./menu.cjs");
const { createDesktopLauncher, openSetupWindow } = require("./enterprise-setup.cjs");
const { installNavigation, linkFromArgv, parseInternalLink } = require("./navigation.cjs");
const { startDesktopBridge } = require("./stdio-bridge.cjs");
const { commands: cliInstallCommands } = require("./cli-install.cjs");
const nativeEntry = require("./native-entry.cjs");
const { withLoginEnvironment } = require("./login-path.cjs");
const sshTransport = require("./ssh-transport.cjs");
const { desktopRoute, assets, local, matchesRenderer, scheme } = require("./renderer.cjs");
const { appId, createWindowState, minimum, profilePath, showWhenReady } = require("./window-state.cjs");
const { join, resolve } = require("node:path");
const { existsSync } = require("node:fs");

app.setName("Pilsner");
const nativeBinary = () => nativeEntry.executable({
  packaged: app.isPackaged, resources: process.resourcesPath, override: process.env.PILSNER_DESKTOP_CLI,
});
const cliArgs = nativeEntry.argumentsForCli(process.argv, process.defaultApp);
if (cliArgs !== null) {
  try {
    void nativeEntry.runCli(nativeBinary(), cliArgs).then(code => app.exit(code), error => {
      console.error("Pilsner CLI could not start:", error.message);
      app.exit(1);
    });
  } catch (error) {
    console.error(error.message);
    app.exit(1);
  }
  return;
}
const defaultHome = join(app.getPath("home"), ".pilsner");
const selectedHome = resolve(process.env.PILSNER_HOME || defaultHome);
const profile = profilePath(app.getPath("appData"), selectedHome, defaultHome);
app.setPath("userData", profile);
app.setAppUserModelId(appId);
if (process.platform === "linux") app.setDesktopName(appId + ".desktop");

let renderer;
let bridge;
let readLocalDaemonStatus;
let managedUnavailable = false;
let registerBrowser;
let registerMenu;
const registered = new WeakSet();
const bundledRenderer = !process.env.PILSNER_DESKTOP_RENDERER &&
  (app.isPackaged || !!process.env.PILSNER_DESKTOP_CLI);
const enterpriseSetup = createDesktopLauncher({
  bundledRenderer, packaged: app.isPackaged, mas: process.mas,
  resources: process.resourcesPath, profile, override: process.env.PILSNER_DESKTOP_ENTERPRISE_SETUP_DIR,
  dialog, focusedWindow: focusedAppWindow,
  restart: () => { app.relaunch(); app.quit(); },
  openPage: url => openSetupWindow({ BrowserWindow, session }, url),
});
const launchFeatures = bundledRenderer ? require("./dist/launch-features.cjs") : null;
launchFeatures?.protectConsoleStreams();
const appLog = launchFeatures && createAppLog(profile, launchFeatures.tailFile);
let attachments;
const attachmentCommands = {
  write_attachment_base64: "writeAttachmentBase64",
  write_attachment_bytes: "writeAttachmentBytes",
  copy_attachment_file: "copyAttachmentFileToManagedStorage",
  read_file_base64: "readManagedFileBase64",
  find_attachment_file: "findManagedAttachmentFile",
  delete_attachment_file: "deleteManagedAttachmentFile",
  garbage_collect_attachment_files: "garbageCollectManagedAttachmentFiles",
};
let chromeMode;
let iconPath;
async function configureWindowAppearance() {
  const baseIconPath = app.isPackaged
    ? join(process.resourcesPath, "icon.png")
    : join(__dirname, "../workspace/packages/desktop/assets/icon-dev.png");
  iconPath = baseIconPath;
  if (!launchFeatures) return;
  chromeMode = launchFeatures.resolveDesktopWindowChromeMode({
    platform: process.platform,
    isPackaged: app.isPackaged,
    override: process.env.PASEO_DESKTOP_WINDOW_CONTROLS,
  });
  const label = process.env.EXPO_PUBLIC_PASEO_DEV_BUILD_LABEL?.trim();
  iconPath = await launchFeatures.resolveAppIconPath({
    isPackaged: app.isPackaged,
    baseIconPath,
    devLabel: /^[a-z0-9._-]{1,60}$/i.test(label ?? "") ? label : null,
    cacheDir: profile,
  }) ?? baseIconPath;
  if (!app.isPackaged) app.dock?.setIcon(iconPath);
}
const pendingProjects = launchFeatures ? new launchFeatures.PendingOpenProjectStore() : null;
const projectPathFromArgv = argv => launchFeatures?.parseOpenProjectPathFromArgv({
  argv, isDefaultApp: Boolean(process.defaultApp),
}) ?? null;
if (bundledRenderer) {
  if (!app.requestSingleInstanceLock()) {
    app.quit();
    return;
  }
  protocol.registerSchemesAsPrivileged([{
    scheme, privileges: { standard: true, secure: true, supportFetchAPI: true },
  }]);
}
let started = false;
const upcomingWindows = [];
const initialLink = bundledRenderer ? linkFromArgv(process.argv) : null;
let upcomingLink = initialLink;
const navigation = bundledRenderer ? installNavigation(ipcMain, isTrustedFrame) : null;
const editorBundle = join(__dirname, "dist/editor-targets.cjs");
const editorEnabled = bundledRenderer && (app.isPackaged || existsSync(editorBundle));
if (editorEnabled) require(editorBundle).installEditorTargets(isTrustedFrame);
function receiveLink(target, sourceWindow) {
  if (!target || !navigation) return false;
  if (!started) {
    upcomingLink = target;
    return true;
  }
  const window = sourceWindow ?? focusedAppWindow() ?? open();
  if (window.isMinimized()) window.restore();
  window.focus();
  navigation.open(window.webContents, target);
  return true;
}
function focusedAppWindow() {
  const focused = BrowserWindow.getFocusedWindow();
  return focused && registered.has(focused.webContents) ? focused
    : BrowserWindow.getAllWindows().find(window => registered.has(window.webContents));
}
if (bundledRenderer) {
  ipcMain.handle("pilsner:desktop:pending-open-project", event =>
    isTrustedFrame(event) ? pendingProjects.take(event.sender.id) : null);
  app.on("open-url", (event, url) => {
    event.preventDefault();
    receiveLink(parseInternalLink(url));
  });
}
app.on("second-instance", (_event, argv) => {
  if (receiveLink(linkFromArgv(argv))) return;
  const route = desktopRoute(argv);
  if (!route && argv.some(arg => /^[a-z][a-z0-9+.-]*:\/\//i.test(arg))) return;
  const projectPath = route ? null : projectPathFromArgv(argv);
  if (!started) {
    if (route || projectPath) upcomingWindows.push({ route, projectPath });
    return;
  }
  const existing = focusedAppWindow();
  if (route || projectPath || !existing) {
    open({ route, projectPath });
  } else {
    if (existing.isMinimized()) existing.restore();
    existing.focus();
  }
});
async function selectRenderer() {
  if (bundledRenderer) {
    const root = app.isPackaged ? process.resourcesPath : join(__dirname, "../workspace");
    protocol.handle(scheme, await assets(join(root, app.isPackaged ? "app-dist" : "packages/app/dist")));
    return local;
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

function isTrustedFrame({ sender, senderFrame }) {
  return registered.has(sender) && !sender.isDestroyed() && senderFrame && senderFrame === sender.mainFrame &&
    matchesRenderer(senderFrame.url, renderer);
}

function mayUseLocalHost(event) {
  return bridge && isTrustedFrame(event);
}

function installOpener() {
  const policy = launchFeatures.createExternalProtocolPolicy({
    userDataPath: profile,
    prompt: launchFeatures.showExternalProtocolPrompt,
    onStorageError: () => console.warn("Could not read or write external protocol consent."),
  });
  let pending = 0;
  ipcMain.handle("paseo:opener:openUrl", async (event, value) => {
    if (!isTrustedFrame(event) || typeof value !== "string" || value.length > 2048 ||
        /[\x00-\x20\x7f]/.test(value) || pending >= 8) return false;
    const parentWindow = BrowserWindow.fromWebContents(event.sender);
    if (!parentWindow || parentWindow.isDestroyed()) return false;
    let url;
    try { url = new URL(value); } catch { return false; }
    if (url.protocol === "pilsner:" || url.protocol === "paseo:") {
      return receiveLink(parseInternalLink(value), parentWindow);
    }
    if (url.protocol === scheme + ":" || url.username || url.password) return false;
    const opener = launchFeatures.createExternalUrlOpener({
      trustedOrigin: null,
      openInternal: async () => {}, // The packaged router above handles both internal schemes.
      async openExternal(target) {
        if (!isTrustedFrame(event)) throw new Error("Desktop opener request expired.");
        await shell.openExternal(target);
      },
      policy,
    });
    pending++;
    try { return await opener.open(value, { parentWindow }); }
    finally { pending--; }
  });
  ipcMain.handle("paseo:opener:listAllowedProtocols", event =>
    isTrustedFrame(event) ? policy.listAllowedProtocols() : []);
  ipcMain.handle("paseo:opener:resetAllowedProtocols", async event => {
    if (!isTrustedFrame(event)) throw new Error("Desktop opener request refused.");
    await policy.resetAllowedProtocols();
  });
}

async function connectLocal() {
  if (!bundledRenderer) return;
  if (process.env.PILSNER_DESKTOP_LOCAL === "0") {
    attachments = launchFeatures.createDesktopAttachmentManager(selectedHome);
    return;
  }
  if (!app.isPackaged && !process.env.PILSNER_HOME) {
    throw new Error("Desktop development requires an isolated PILSNER_HOME.");
  }
  const binary = nativeBinary();
  const env = await withLoginEnvironment(process.env);
  let managed;
  try {
    managed = await enterpriseSetup?.prepareHost();
  } catch {
    managedUnavailable = true;
    return;
  }
  const home = managed?.home ?? selectedHome;
  if (managed) env.PILSNER_HOME = home;
  bridge = await startDesktopBridge({
    binary,
    env,
    home,
    managedDeployment: managed?.managedDeployment,
    listen: managed ? managed.listen : app.isPackaged ? undefined : "127.0.0.1:0",
    onEndpoint(change) {
      if (!bridge || bridge.serverId !== change.serverId) return;
      appLog.write("Local host endpoint changed");
      void registerBrowser?.proxy.invalidate();
      for (const window of BrowserWindow.getAllWindows()) {
        const contents = window.webContents;
        if (registered.has(contents) && matchesRenderer(contents.getURL(), renderer)) {
          contents.send("pilsner:desktop:moved", change);
        }
      }
    },
  }).catch(error => {
    if (!managed) throw error;
    managedUnavailable = true;
    return null;
  });
  if (!bridge) return;
  attachments = launchFeatures.createDesktopAttachmentManager(home);
  readLocalDaemonStatus = nativeEntry.daemonStatusReader({ binary, home, env });
  appLog.write("Local host connected");
  ipcMain.on("pilsner:desktop:listen", event => {
    event.returnValue = mayUseLocalHost(event) ? bridge.listen : null;
  });
  ipcMain.handle("pilsner:desktop:ticket", async (event, listen) => {
    if (!mayUseLocalHost(event) || listen !== bridge.listen) return null;
    try {
      const ticket = await bridge.ticket();
      return mayUseLocalHost(event) && listen === bridge.listen ? ticket : null;
    } catch {
      return null;
    }
  });
  registerBrowser = await installBrowser(ipcMain, mayUseLocalHost, () => bridge, profile);
}

const windowState = createWindowState(profile, () => {
  const primary = screen.getPrimaryDisplay();
  return [primary, ...screen.getAllDisplays().filter(display => display.id !== primary.id)]
    .map(display => display.workArea);
});

function open({ route = null, projectPath = null } = {}) {
  const persistState = bundledRenderer && BrowserWindow.getAllWindows().length === 0;
  const { bounds, maximized } = windowState.placement(persistState);
  const window = new BrowserWindow({
    title: "Pilsner",
    show: false,
    ...bounds,
    minWidth: Math.min(minimum.width, bounds.width),
    minHeight: Math.min(minimum.height, bounds.height),
    icon: iconPath,
    ...(chromeMode ? {
      backgroundColor: launchFeatures.getWindowBackgroundColor(launchFeatures.resolveSystemWindowTheme()),
      ...launchFeatures.getMainWindowChromeOptions({ mode: chromeMode }),
    } : {}),
    webPreferences: {
      sandbox: true,
      contextIsolation: true,
      nodeIntegration: false,
      webviewTag: Boolean(registerBrowser),
      preload: join(__dirname, "preload.cjs"),
      additionalArguments: [
        ...(editorEnabled ? ["--pilsner-editor-targets"] : []),
        ...(navigation ? ["--pilsner-navigation"] : []),
        ...(chromeMode ? [launchFeatures.windowChromeModeArgument(chromeMode)] : []),
        ...(registerProjection ? ["--pilsner-native-projection"] : []),
        ...(bridge ? ["--pilsner-listen=" + bridge.listen] : []),
        ...(bridge ? ["--pilsner-server-id=" + bridge.serverId] : []),
        ...(bridge && process.env.PILSNER_DESKTOP_BROWSER_AUTOMATION === "1"
          ? ["--pilsner-browser-automation"] : []),
        ...(bridge && process.env.PILSNER_DESKTOP_BROWSER_AUTOMATION === "1" &&
          process.env.PILSNER_DESKTOP_BROWSER_ACTIONS === "1" ? ["--pilsner-browser-actions"] : []),
      ],
    },
  });
  registered.add(window.webContents);
  if (attachments) {
    const id = window.webContents.id;
    attachments.registerWindow(id);
    window.webContents.on("did-start-navigation", (event, _url, isInPlace, isMainFrame) => {
      if ((event.isMainFrame ?? isMainFrame) && !(event.isInPlace ?? isInPlace)) {
        attachments.windowLoading(id);
      }
    });
    window.webContents.once("destroyed", () => attachments.unregisterWindow(id));
  }
  if (chromeMode) launchFeatures.applyDesktopWindowChromeMode({ win: window, mode: chromeMode });
  launchFeatures?.setupWindowResizeEvents(window);
  launchFeatures?.setupDarwinCompositorWatchdog(window);
  if (projectPath) {
    const id = window.webContents.id;
    pendingProjects.set(id, projectPath);
    window.webContents.once("destroyed", () => pendingProjects.delete(id));
  }
  navigation?.attach(window.webContents, url => matchesRenderer(url, renderer));
  registerProjection?.(window.webContents, renderer);
  registerBrowser?.(window.webContents);
  registerMenu?.(window.webContents);
  window.webContents.setWindowOpenHandler(({ url }) => {
    if (navigation && matchesRenderer(window.webContents.getURL(), renderer)) {
      receiveLink(parseInternalLink(url), window);
    }
    return { action: "deny" };
  });
  for (const name of ["will-navigate", "will-redirect", "will-frame-navigate"]) {
    window.webContents.on(name, (event, destination) => {
      const url = typeof destination === "string" ? destination : event.url;
      if (!matchesRenderer(url, renderer)) {
        event.preventDefault();
        if (name === "will-frame-navigate" && event.isMainFrame &&
            event.initiator === window.webContents.mainFrame && navigation &&
            matchesRenderer(window.webContents.getURL(), renderer)) {
          receiveLink(parseInternalLink(url), window);
        }
      }
    });
  }
  let reloads = [];
  window.webContents.on("render-process-gone", (_event, details) => {
    if (details.reason === "clean-exit" || window.isDestroyed() ||
        !matchesRenderer(window.webContents.getURL(), renderer)) return;
    const now = Date.now();
    reloads = reloads.filter(at => now - at < 60_000);
    if (reloads.length >= 3) {
      appLog?.write(`Renderer recovery limit reached (${details.reason})`);
      return;
    }
    appLog?.write(`Reloading renderer (${details.reason})`);
    reloads.push(now);
    window.webContents.reload();
  });
  if (persistState) windowState.track(window);
  showWhenReady(window, maximized);
  void window.loadURL(route ? new URL(route, renderer).href : renderer.href);
  return window;
}

void app
  .whenReady()
  .then(async () => {
    if (process.platform === "darwin") {
      if (bundledRenderer && app.isPackaged && !process.mas) {
        require("./mac-touch-id.cjs").configureMacTouchId(app);
      }
      app.setAboutPanelOptions({ credits: "Pilsner is a trademark of MCP Capital LLC." });
    }
    await configureWindowAppearance();
    if (!launchFeatures && !app.isPackaged) app.dock?.setIcon(iconPath);
    renderer = await selectRenderer();
    appLog?.write("Desktop renderer ready");
    if (launchFeatures) {
      installOpener();
      launchFeatures.registerWindowManager({
        mode: chromeMode,
        authorize: isTrustedFrame,
      });
      ipcMain.handle("paseo:window:openNew", (event, input) => {
        if (!isTrustedFrame(event)) throw new Error("Desktop window request refused.");
        const projectPath = input?.pendingOpenProjectPath;
        if (projectPath != null && (typeof projectPath !== "string" || projectPath.length > 4096 ||
            !launchFeatures.isExistingDirectoryAbsolutePath(projectPath))) {
          throw new Error("Select an existing local directory.");
        }
        open({ projectPath });
      });
      launchFeatures.registerNotificationHandlers({
        trust: isTrustedFrame,
        icon: app.isPackaged ? join(process.resourcesPath, "icon.png") : undefined,
      });
      const commands = launchFeatures.createDesktopSettingsCommandHandlers({
        settingsStore: launchFeatures.getDesktopSettingsStore(),
      });
      commands.desktop_sandbox_diagnostics = () => {
        const disabledByEnvironment = Boolean(process.env.ELECTRON_DISABLE_SANDBOX);
        return launchFeatures.describeSandbox({
          disabled: app.commandLine.hasSwitch("no-sandbox") || disabledByEnvironment,
          launcherReason: disabledByEnvironment ? "requested by ELECTRON_DISABLE_SANDBOX" : undefined,
        });
      };
      commands.desktop_app_logs = () => appLog.read();
      commands.desktop_get_system_idle_time = () => powerMonitor.getSystemIdleTime() * 1000;
      commands.desktop_get_runtime_info = () => ({
        appVersion: app.getVersion(),
        runningUnderARM64Translation: app.runningUnderARM64Translation === true,
      });
      Object.assign(commands, cliInstallCommands({
        home: app.getPath("home"),
        source: app.isPackaged ? join(process.resourcesPath, "bin", "pilsner") : process.env.PILSNER_DESKTOP_CLI,
        env: process.env,
      }));
      const transport = sshTransport.commands({ env: () => process.env, trustedFrame: isTrustedFrame });
      ipcMain.handle("pilsner:desktop:settings", async (event, command, args) => {
        if (!isTrustedFrame(event)) throw new Error("Desktop settings request refused.");
        if (command === "cli_daemon_status") {
          if (args !== undefined || !readLocalDaemonStatus) {
            throw new Error("Local daemon status is unavailable.");
          }
          const status = await readLocalDaemonStatus();
          if (!isTrustedFrame(event)) throw new Error("Desktop settings request expired.");
          return status;
        }
        if (typeof command === "string" && Object.hasOwn(attachmentCommands, command)) {
          if (!attachments) throw new Error("Local attachments are unavailable.");
          return attachments[attachmentCommands[command]](args ?? {}, event.sender.id);
        }
        if (typeof command === "string" && Object.hasOwn(transport, command)) return transport[command](event,args);
        if (typeof command !== "string" || !Object.hasOwn(commands, command)) {
          throw new Error("Desktop settings command unavailable.");
        }
        return commands[command](args);
      });
    }
    const policies = join(__dirname, "dist/browser-features.cjs");
    if (bundledRenderer && (app.isPackaged || existsSync(policies))) {
      const { extractOrigin, installAppSessionPermissions, registerDialogHandlers } = require(policies);
      installAppSessionPermissions(session.defaultSession, {
        trustedOrigin: extractOrigin(renderer.href),
        isAppWindow: contents => registered.has(contents),
      });
      registerDialogHandlers(isTrustedFrame);
    }
    await connectLocal();
    registerMenu = installMenu(ipcMain, {
      openWindow: () => open(),
      openEnterpriseSetup: enterpriseSetup ? () => void enterpriseSetup.open() : null,
      activeBrowser: contents => registerBrowser?.activeBrowser(contents),
      trustedFrame: isTrustedFrame,
    });
    const route = bundledRenderer ? desktopRoute(process.argv) : null;
    const projectPath = route || initialLink ? null : projectPathFromArgv(process.argv);
    const firstWindow = open({ route, projectPath });
    started = true;
    if (managedUnavailable) void enterpriseSetup.showManagedUnavailable();
    if (upcomingLink) {
      receiveLink(upcomingLink, firstWindow);
      upcomingLink = null;
    }
    for (const target of upcomingWindows.splice(0)) open(target);
    app.on("activate", () => {
      if (BrowserWindow.getAllWindows().length === 0) open();
    });
  })
  .catch((error) => {
    appLog?.write("Desktop startup failed");
    console.error(error.message);
    app.exit(1);
  });
app.once("before-quit", (event) => {
  if (!bridge && !enterpriseSetup) return;
  event.preventDefault();
  const current = bridge;
  bridge = undefined;
  void Promise.allSettled([current?.close(), enterpriseSetup?.close(), registerBrowser?.proxy.dispose()])
    .then(() => app.quit());
});
app.on("window-all-closed", () => {
  if (process.platform !== "darwin") app.quit();
});
