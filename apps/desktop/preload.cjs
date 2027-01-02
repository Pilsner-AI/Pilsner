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
  desktop.supportsAppUpdates = false;
  const chromeArgument = "--paseo-window-chrome-mode=";
  const chromeMode = process.argv.find(value => value.startsWith(chromeArgument))?.slice(chromeArgument.length);
  if (["native-mac", "custom-windows", "custom-linux"].includes(chromeMode)) {
    desktop.windowChromeMode = chromeMode;
  }
  const channel = "pilsner:navigation:open";
  const channels = {
    "open-agent": channel,
    "notification-click": "paseo:event:notification-click",
    "browser-shortcut": "paseo:event:browser-shortcut",
    "browser-shortcut-input": "paseo:event:browser-shortcut-input",
    "browser-new-tab-request": "paseo:event:browser-new-tab-request",
    "browser-focus-guard": "paseo:event:browser-focus-guard",
    "browser-proxy-ticket-request": "paseo:event:browser-proxy-ticket-request",
    "browser-proxy-status": "paseo:event:browser-proxy-status",
    "local-daemon-transport-event": "paseo:event:local-daemon-transport-event",
  };
  desktop.events = {
    on(name, handler) {
      if (!Object.hasOwn(channels, name) || typeof handler !== "function") return;
      const listener = (_event, target) => handler(target);
      ipcRenderer.on(channels[name], listener);
      return () => ipcRenderer.removeListener(channels[name], listener);
    },
  };
  desktop.agentNavigation = {
    ready: () => ipcRenderer.invoke("pilsner:navigation:ready"),
  };
  desktop.getPendingOpenProject = () => ipcRenderer.invoke("pilsner:desktop:pending-open-project");
  desktop.window = {
    openNew: options => ipcRenderer.invoke("paseo:window:openNew", options),
    getCurrentWindow: () => ({
      minimize: () => ipcRenderer.invoke("paseo:window:minimize"),
      close: () => ipcRenderer.invoke("paseo:window:close"),
      toggleMaximize: () => ipcRenderer.invoke("paseo:window:toggleMaximize"),
      isMaximized: () => ipcRenderer.invoke("paseo:window:isMaximized"),
      setFullscreen: value => ipcRenderer.invoke("paseo:window:setFullscreen", value),
      isFullscreen: () => ipcRenderer.invoke("paseo:window:isFullscreen"),
      updateChrome: value => ipcRenderer.invoke("paseo:window:updateChrome", value),
      setBadgeCount: count => ipcRenderer.invoke("paseo:window:setBadgeCount", count),
      onResized(handler) {
        if (typeof handler !== "function") return;
        const listener = (_event, payload) => handler(payload);
        ipcRenderer.on("paseo:window:resized", listener);
        return () => ipcRenderer.removeListener("paseo:window:resized", listener);
      },
    }),
  };
  desktop.invoke = (command, args) => ipcRenderer.invoke("pilsner:desktop:settings", command, args);
  desktop.notification = {
    isSupported: () => ipcRenderer.invoke("paseo:notification:isSupported"),
    sendNotification: input => ipcRenderer.invoke("paseo:notification:send", input),
  };
  desktop.opener = {
    openUrl: url => ipcRenderer.invoke("paseo:opener:openUrl", url),
    listAllowedProtocols: () => ipcRenderer.invoke("paseo:opener:listAllowedProtocols"),
    resetAllowedProtocols: () => ipcRenderer.invoke("paseo:opener:resetAllowedProtocols"),
  };
  desktop.menu = {
    setCapturingShortcut: value => ipcRenderer.invoke("pilsner:menu:capture", value),
    showContextMenu: input => ipcRenderer.invoke("pilsner:menu:context", input),
  };
  desktop.dialog = {
    ask: (message, input) => ipcRenderer.invoke("paseo:dialog:ask", message, input),
    askWithCheckbox: (message, input) => ipcRenderer.invoke("paseo:dialog:askWithCheckbox", message, input),
    open: input => ipcRenderer.invoke("paseo:dialog:open", input),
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
    serverId: () => process.argv.find(arg => arg.startsWith("--pilsner-server-id="))?.slice(20),
    onMove: (callback) => { listener = callback; },
    ticket: (target) => target === listen
      ? ipcRenderer.invoke("pilsner:desktop:ticket", target)
      : Promise.resolve(null),
  });
  Object.assign(desktop, {
    browserHostLabel: "Pilsner Desktop",
    browserAutomationCommands: process.argv.includes("--pilsner-browser-automation")
      ? ["list_tabs", "snapshot", "wait", "screenshot",
        ...(process.argv.includes("--pilsner-browser-actions") ? ["click"] : [])] : ["list_tabs"],
    browser: {
      profilePartition: "persist:paseo-browser",
      listProfiles: () => ipcRenderer.invoke("pilsner:browser:profiles"),
      createProfile: input => ipcRenderer.invoke("pilsner:browser:create-profile", input),
      renameProfile: input => ipcRenderer.invoke("pilsner:browser:rename-profile", input),
      removeProfile: input => ipcRenderer.invoke("pilsner:browser:remove-profile", input),
      clearProfile: input => ipcRenderer.invoke("pilsner:browser:clear-profile", input),
      setShortcutPolicy: input => ipcRenderer.invoke("paseo:browser:set-shortcut-policy", input),
      focus: id => ipcRenderer.invoke("pilsner:browser:focus", id),
      setGuide: (id, category, generation) => ipcRenderer.invoke("pilsner:browser:guide", id, category, generation),
      guideTarget: (id, generation, index, action) =>
        ipcRenderer.invoke("pilsner:browser:guide-target", id, generation, index, action),
      captureElement: (id, rect) => ipcRenderer.invoke("pilsner:browser:capture-element", id, rect),
      copyElement: input => ipcRenderer.invoke("pilsner:browser:copy-element", input),
      ensureHostProxy: input => ipcRenderer.invoke("paseo:browser-proxy:ensure-host", input),
      getHostProxyStatus: id => ipcRenderer.invoke("paseo:browser-proxy:get-status", id),
      releaseHostProxy: id => ipcRenderer.invoke("paseo:browser-proxy:release-host", id),
      deliverProxyTicket: input => ipcRenderer.invoke("paseo:browser-proxy:deliver-ticket", input),
      registerAttachedBrowser: input => ipcRenderer.invoke("pilsner:browser:register", input),
      unregisterWorkspaceBrowser: id => ipcRenderer.invoke("pilsner:browser:unregister", id),
      setWorkspaceActiveBrowser: input => ipcRenderer.invoke("pilsner:browser:active", input),
      executeAutomationCommand: (request, context) =>
        ipcRenderer.invoke("pilsner:browser:inventory", request, context),
      acknowledgeFocusGuard: input => ipcRenderer.send("paseo:browser:focus-guard-ready", input),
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
