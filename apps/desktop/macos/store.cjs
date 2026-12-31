/* Mac App Store client: run the bundled web workspace without desktop bridges. */
const { mkdirSync } = require("node:fs");
const { join } = require("node:path");
const { assets, local, matchesRenderer, scheme } = require("../renderer.cjs");

const policy = [
  "default-src 'none'",
  "script-src 'self' 'wasm-unsafe-eval'",
  "style-src 'self' 'unsafe-inline'",
  "img-src 'self' data: blob:",
  "font-src 'self' data:",
  "media-src 'self' blob:",
  "worker-src 'self' blob:",
  "connect-src 'self' ws: wss: https:",
  "base-uri 'none'",
  "frame-ancestors 'none'",
  "form-action 'none'",
].join("; ");

function externalLink(value) {
  try {
    const parsed = new URL(value);
    return parsed.protocol === "https:" && !parsed.username && !parsed.password
      ? parsed.href : null;
  } catch {
    return null;
  }
}

function allowedPermission(permission, url) {
  return permission === "clipboard-sanitized-write" && matchesRenderer(url, local);
}

async function start({ app, BrowserWindow, protocol, session, shell }) {
  app.setName("Pilsner");
  // Separate development profile from the full desktop even outside an App Sandbox.
  const profile = join(app.getPath("appData"), "Pilsner Mac");
  mkdirSync(profile, { recursive: true, mode: 0o700 });
  app.setPath("userData", profile);
  protocol.registerSchemesAsPrivileged([{
    scheme, privileges: { standard: true, secure: true, supportFetchAPI: true },
  }]);
  await app.whenReady();
  const clientSession = session.fromPartition("persist:pilsner-mac");
  const respond = await assets(join(process.resourcesPath, "app-dist"));
  clientSession.protocol.handle(scheme, async request => {
    const content = await respond(request);
    content.headers.set("content-security-policy", policy);
    return content;
  });
  clientSession.setPermissionCheckHandler((_contents, permission, origin) =>
    allowedPermission(permission, origin));
  clientSession.setPermissionRequestHandler((_contents, permission, respond, details) =>
    respond(allowedPermission(permission, details.requestingUrl)));

  const windows = new Set();
  function open() {
    const win = new BrowserWindow({
      width: 1320, height: 850, minWidth: 420, minHeight: 440,
      title: "Pilsner",
      webPreferences: {
        session: clientSession,
        contextIsolation: true,
        sandbox: true,
        nodeIntegration: false,
        webSecurity: true,
        webviewTag: false,
      },
    });
    windows.add(win);
    win.on("closed", () => windows.delete(win));
    const view = win.webContents;
    view.setWindowOpenHandler(({ url }) => {
      const external = matchesRenderer(view.getURL(), local) && externalLink(url);
      if (external) void shell.openExternal(external).catch(() => {});
      return { action: "deny" };
    });
    for (const name of ["will-navigate", "will-redirect", "will-frame-navigate"]) {
      view.on(name, (event, legacyUrl) => {
        if (!matchesRenderer(event.url ?? legacyUrl, local)) event.preventDefault();
      });
    }
    view.on("will-attach-webview", event => event.preventDefault());
    void win.loadURL(local.href).catch(error => {
      console.error("Pilsner workspace did not load:", error.message);
      win.close();
    });
  }
  open();
  app.on("activate", () => { if (windows.size === 0) open(); });
}

if (require.main === module) {
  const electron = require("electron");
  void start(electron).catch(error => {
    console.error("Pilsner could not start:", error.message);
    electron.app.exit(1);
  });
}

module.exports = { allowedPermission, externalLink, policy, start };
