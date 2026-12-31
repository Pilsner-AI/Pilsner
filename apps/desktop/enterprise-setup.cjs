const { execFile, spawn } = require("node:child_process");
const { randomUUID } = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const { isDeepStrictEqual, promisify } = require("node:util");

const PROVISIONING = "Your administrator has not finished provisioning Enterprise setup on this device. Ask them to install the organization’s trust.json and deployment.json in " + adminConfigDirectory() + ". Then reopen File > Enterprise Setup.";
const INVALID_CONFIGURATION = "This configuration does not match the trusted setup for this device. Ask your administrator for the correct configuration file and a separate one-use invitation.";
const FAILED = "The local Enterprise setup service could not start. Ask your administrator to check this device's setup.";
const MANAGED_UNAVAILABLE = "The managed host is unavailable. Finish enrollment in File > Enterprise Setup, then restart Pilsner. If already enrolled, ask your administrator to check the deployment, signed license and current policy.";
const MAX_MANIFEST = 4096;
const MAX_CONFIGURATION = 64 * 1024;
const EXECUTABLE = process.platform === "win32" ? "pilsner-enterprise.exe" : "pilsner-enterprise";
const READY_PREFIX = "Open http://127.0.0.1:";
const READY_SUFFIX = " in a browser on this machine. Setup closes in 15 minutes or when you stop it.";

function adminConfigDirectory(platform = process.platform, programData = process.env.ProgramData) {
  if (platform === "darwin") return "/Library/Application Support/Pilsner/enterprise";
  if (platform === "win32") return path.win32.join(programData || "C:\\ProgramData", "Pilsner", "enterprise");
  return "/etc/pilsner/enterprise";
}

const exists = filename => !!fs.lstatSync(filename, { throwIfNoEntry: false });

function deploymentSource({ override, resources }) {
  const packaged = resources && path.join(resources, "bin");
  if (override != null) return { directory: override, packaged };
  const admin = adminConfigDirectory();
  if (packaged && exists(admin)) {
    const { uid } = protectedDirectory(admin);
    if (process.platform !== "win32" && uid !== 0) throw new Error(PROVISIONING);
    return { directory: admin, packaged };
  }
  return { directory: resources && path.join(resources, "enterprise"), packaged };
}

function validPath(value) {
  return typeof value === "string" && value.length <= 4096 &&
    path.isAbsolute(value) && !/[\x00-\x1f\x7f]/.test(value) &&
    (process.platform !== "win32" || /^[a-z]:[\\/]/i.test(value));
}

function protectedInput(filename, directory, owner) {
  const info = fs.lstatSync(filename);
  if ((directory ? !info.isDirectory() : !info.isFile()) ||
      (process.platform !== "win32" && ((info.mode & 0o022) !== 0 ||
        (owner !== undefined && info.uid !== owner)))) throw new Error(PROVISIONING);
  return info;
}

function protectedDirectory(directory) {
  if (!validPath(directory)) throw new Error(PROVISIONING);
  const root = path.resolve(directory);
  const info = protectedInput(root, true);
  if (process.platform !== "win32" && info.uid !== 0 && info.uid !== process.getuid()) throw new Error(PROVISIONING);
  const real = fs.realpathSync(root);
  if (root !== real && !(process.platform === "win32" && root.toLowerCase() === real.toLowerCase())) {
    throw new Error(PROVISIONING);
  }
  return { root, uid: info.uid };
}

function readJson(filename, limit) {
  if (!validPath(filename) || !fs.lstatSync(filename).isFile()) throw new Error(PROVISIONING);
  const descriptor = fs.openSync(filename, fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0));
  try {
    const bytes = Buffer.alloc(limit + 1);
    const length = fs.readSync(descriptor, bytes, 0, bytes.length, 0);
    if (length > limit) throw new Error(PROVISIONING);
    return JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes.subarray(0, length)));
  } finally { fs.closeSync(descriptor); }
}

function exactFields(value, keys) {
  return value && typeof value === "object" && !Array.isArray(value) &&
    Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key));
}

function targetOrigin(manifest, allowLoopback) {
  const id = value => typeof value === "string" && ![".", ".."].includes(value) &&
    /^(?!-)[A-Za-z0-9._:@-]{1,128}$/.test(value) && !/[\r\n]/.test(value);
  if (manifest.version !== 1 || !id(manifest.organization) || !id(manifest.machine) ||
      typeof manifest.managementOrigin !== "string" || manifest.managementOrigin.length > 2048) throw new Error();
  const origin = new URL(manifest.managementOrigin);
  if (origin.username || origin.password || origin.pathname !== "/" ||
      origin.search || origin.hash || ![origin.origin, origin.origin + "/"].includes(manifest.managementOrigin) ||
      !(origin.protocol === "https:" || (allowLoopback && origin.protocol === "http:" && origin.hostname === "127.0.0.1"))) {
    throw new Error();
  }
  return origin.origin;
}

function privateStateFile(filename) {
  if (!validPath(filename)) throw new Error(PROVISIONING);
  const input = path.resolve(filename);
  const dir = fs.realpathSync(path.dirname(input));
  const info = protectedInput(dir, true, process.getuid?.());
  if (process.platform !== "win32" && (info.mode & 0o077) !== 0) throw new Error(PROVISIONING);
  const target = path.join(dir, path.basename(input));
  const existing = fs.lstatSync(target, { throwIfNoEntry: false });
  if (existing && (!existing.isFile() || (process.platform !== "win32" &&
      ((existing.mode & 0o022) !== 0 || existing.uid !== info.uid)))) throw new Error(PROVISIONING);
  return target;
}

function setupBundle(directory, packagedDirectory) {
  const { root, uid } = protectedDirectory(directory);
  const trust = path.join(root, "trust.json");
  protectedInput(trust, false, uid);
  fs.accessSync(trust, fs.constants.R_OK);
  // An explicit administrator bundle can supply the helper. A portable import never can.
  const helper = packagedDirectory && (root === adminConfigDirectory() ||
      root === path.join(path.dirname(packagedDirectory), "enterprise") || !exists(path.join(root, EXECUTABLE)))
    ? protectedDirectory(packagedDirectory) : { root, uid };
  const binary = path.join(helper.root, EXECUTABLE);
  protectedInput(binary, false, helper.uid);
  fs.accessSync(binary, fs.constants.X_OK);
  return { root, uid, binary, trust };
}

function setupCommand({ binary, trust }, manifest, origin) {
  const database = privateStateFile(manifest.database);
  const key = privateStateFile(manifest.keyFile);
  if (process.platform === "win32" ? database.toLowerCase() === key.toLowerCase() : database === key) {
    throw new Error(PROVISIONING);
  }
  return {
    binary, root: path.dirname(binary),
    binding: { organization: manifest.organization, machine: manifest.machine, database, key, origin, trust },
    args: ["--db", database, "--trust-file", trust, "setup", manifest.organization, manifest.machine,
      "--management-origin", origin, "--key-file", key],
  };
}

function loadProvisioning(directory, packagedDirectory) {
  try {
    const bundle = setupBundle(directory, packagedDirectory);
    const filename = path.join(bundle.root, "setup.json");
    protectedInput(filename, false, bundle.uid);
    const manifest = readJson(filename, MAX_MANIFEST);
    if (!exactFields(manifest, ["version", "organization", "machine", "managementOrigin", "database", "keyFile"])) {
      throw new Error();
    }
    return setupCommand(bundle, manifest, targetOrigin(manifest, true));
  } catch {
    throw new Error(PROVISIONING);
  }
}

function normalizedTrust(trust) {
  const fields = ["license_keys", "policy_keys"];
  if (!exactFields(trust, fields) && !exactFields(trust, [...fields, "max_lease_seconds"])) throw new Error();
  const lease = Object.hasOwn(trust, "max_lease_seconds") ? trust.max_lease_seconds : 86400;
  if (!Number.isInteger(lease) || lease < 1 || lease > 86400) throw new Error();
  function keys(map) {
    if (!map || typeof map !== "object" || Array.isArray(map) || !Object.keys(map).length) throw new Error();
    return Object.fromEntries(Object.entries(map).map(([id, key]) => {
      if (!/^[A-Za-z0-9._:@-]{1,128}$/.test(id) || typeof key !== "string" || !/^[A-Fa-f0-9]{64}$/.test(key)) {
        throw new Error();
      }
      return [id, key.toLowerCase()];
    }));
  }
  return { license_keys: keys(trust.license_keys), policy_keys: keys(trust.policy_keys), max_lease_seconds: lease };
}

function readPortable(filename, trusted) {
  try {
    const value = readJson(filename, MAX_CONFIGURATION);
    if (!exactFields(value, ["version", "organization", "machine", "managementOrigin", "trust"]) ||
        !isDeepStrictEqual(normalizedTrust(value.trust), trusted)) throw new Error();
    return { ...value, managementOrigin: targetOrigin(value, false) };
  } catch {
    throw new Error(INVALID_CONFIGURATION);
  }
}

async function desktopProvisioning({ override, resources, profile, chooseConfiguration, confirmConfiguration, requireDeployment }) {
  try {
    const { directory, packaged } = deploymentSource({ override, resources });
    const bundle = setupBundle(directory, packaged);
    if (exists(path.join(bundle.root, "setup.json"))) {
      const installed = loadProvisioning(directory, packaged);
      if (requireDeployment) managedBinding(installed.binding);
      return installed;
    }

    // The profile stores a portable binding, never an executable or a trust anchor.
    const state = path.join(protectedDirectory(profile).root, "enterprise");
    const filename = path.join(state, "setup.json");
    if (!exists(state)) {
      if (!chooseConfiguration) throw new Error(PROVISIONING);
      const trusted = normalizedTrust(readJson(bundle.trust, MAX_CONFIGURATION));
      const source = await chooseConfiguration();
      if (!source) return null;
      const manifest = readPortable(source, trusted);
      if (requireDeployment) managedBinding({
        ...manifest, trust: bundle.trust, origin: manifest.managementOrigin,
        database: path.join(state, "host-policy.sqlite"), key: path.join(state, "machine.key"),
      });
      if (!await confirmConfiguration(manifest)) return null;
      // Recheck after the dialogs, then publish a complete, fresh machine binding.
      const current = setupBundle(directory, packaged);
      if (exists(path.join(current.root, "setup.json")) ||
          !isDeepStrictEqual(trusted, normalizedTrust(readJson(current.trust, MAX_CONFIGURATION)))) {
        throw new Error(INVALID_CONFIGURATION);
      }
      const staging = fs.mkdtempSync(state + "-");
      try {
        fs.writeFileSync(path.join(staging, "setup.json"), JSON.stringify(manifest), { flag: "wx", mode: 0o600 });
        if (exists(state)) throw new Error(PROVISIONING);
        fs.renameSync(staging, state);
      } finally { fs.rmSync(staging, { recursive: true, force: true }); }
    }
    const stateInfo = protectedDirectory(state);
    protectedInput(filename, false, stateInfo.uid);
    const checked = setupBundle(directory, packaged);
    const manifest = readPortable(filename, normalizedTrust(readJson(checked.trust, MAX_CONFIGURATION)));
    const config = setupCommand(checked, {
      ...manifest, database: path.join(state, "host-policy.sqlite"), keyFile: path.join(state, "machine.key"),
    }, manifest.managementOrigin);
    if (requireDeployment) managedBinding(config.binding);
    return config;
  } catch (error) {
    throw new Error(error?.message === INVALID_CONFIGURATION ? INVALID_CONFIGURATION : PROVISIONING);
  }
}

function managedBinding(binding) {
  const { root, uid } = protectedDirectory(path.dirname(binding.trust));
  const filename = path.join(root, "deployment.json");
  protectedInput(filename, false, uid);
  protectedInput(binding.trust, false, uid);
  const descriptor = readJson(filename, MAX_CONFIGURATION);
  const trusted = normalizedTrust(readJson(binding.trust, MAX_CONFIGURATION));
  const allowed = ["organization", "machine", "local_subject", "local_groups", "repository",
    "hook_keys", "required_hooks", "database", "license_keys", "policy_keys", "max_lease_seconds", "fleet_approvals"];
  if (!descriptor || Object.keys(descriptor).some(key => !allowed.includes(key)) ||
      descriptor.organization !== binding.organization || descriptor.machine !== binding.machine ||
      typeof descriptor.local_subject !== "string" || !descriptor.local_subject ||
      (Object.hasOwn(descriptor, "database") && descriptor.database !== binding.database)) throw new Error();
  for (const field of ["license_keys", "policy_keys", "max_lease_seconds"]) {
    if (Object.hasOwn(descriptor, field) &&
        !isDeepStrictEqual(normalizedTrust({ ...trusted, [field]: descriptor[field] }), trusted)) throw new Error();
  }
  if (descriptor.fleet_approvals != null &&
      (descriptor.fleet_approvals.management_origin !== binding.origin ||
       descriptor.fleet_approvals.machine_key_file !== binding.key)) throw new Error();
  return { ...descriptor, ...trusted, database: binding.database };
}

async function verifyManagedAccess(config, deployment, home) {
  const { binding, binary, root } = config;
  const example = path.join(home, "check-" + randomUUID() + ".json");
  const scope = deployment.repository == null ? "machine/" + binding.machine : "repo/" + deployment.repository;
  fs.writeFileSync(example, JSON.stringify({
    subject: deployment.local_subject, groups: deployment.local_groups,
    repository: deployment.repository, action: "workspace_open", resource: scope + "/workspace_open",
  }), { mode: 0o600, flag: "wx" });
  try {
    // This read-only operation verifies both signatures, their scope, revisions and expiry.
    const { stdout } = await promisify(execFile)(binary, [
      "--db", binding.database, "--trust-file", binding.trust, "simulate-policy",
      binding.organization, binding.machine, "--example-file", example,
    ], { cwd: root, env: childEnvironment(), windowsHide: true, timeout: 10000, maxBuffer: 16384 });
    const result = JSON.parse(stdout);
    if (result.license?.edition !== "enterprise" || result.license.reason !== "active" ||
        !(result.license.expires_at > Date.now() / 1000) || !(result.policy_revision > 0) ||
        result.decision !== "allow") throw new Error();
  } finally {
    fs.rmSync(example, { force: true });
  }
}

async function prepareManagedDesktop(options) {
  try {
    const { directory } = deploymentSource(options);
    const home = path.join(options.profile, "enterprise-host");
    const imported = path.join(options.profile, "enterprise");
    // A configured machine never falls back to the ordinary host, even if provisioning disappears.
    if (options.override == null && !exists(imported) && !exists(home) &&
        (!directory || (!exists(path.join(directory, "deployment.json")) && !exists(path.join(directory, "setup.json"))))) {
      return null;
    }
    const config = await desktopProvisioning(options);
    const deployment = managedBinding(config.binding);
    if (!exists(config.binding.key) || !exists(config.binding.database)) throw new Error();
    protectedDirectory(options.profile);
    if (!exists(home)) fs.mkdirSync(home, { mode: 0o700 });
    protectedDirectory(home);
    const managedDeployment = privateStateFile(path.join(home, "desktop-deployment.json"));
    await verifyManagedAccess(config, deployment, home);
    const staging = path.join(home, "deployment-" + randomUUID() + ".json");
    fs.writeFileSync(staging, JSON.stringify(deployment), { mode: 0o600, flag: "wx" });
    try { fs.renameSync(staging, managedDeployment); }
    finally { fs.rmSync(staging, { force: true }); }
    return { home, managedDeployment, listen: "127.0.0.1:0" };
  } catch {
    throw new Error(MANAGED_UNAVAILABLE);
  }
}

function childEnvironment(source = process.env) {
  const allowed = new Set(["SYSTEMROOT", "WINDIR", "TMP", "TEMP", "TMPDIR", "HOME", "USERPROFILE",
    "LANG", "LC_ALL"]);
  return Object.fromEntries(Object.entries(source).filter(([key]) => allowed.has(key.toUpperCase())));
}

function startSetup({ binary, root, args }, { readyTimeout = 15_000, closeTimeout = 20_000 } = {}) {
  const child = spawn(binary, args, {
    cwd: root, shell: false, detached: false, windowsHide: true,
    stdio: ["ignore", "ignore", "pipe"], env: childEnvironment(),
  });
  const ready = Promise.withResolvers();
  const closed = Promise.withResolvers();
  let exited = false;
  let stopping = false;
  let port;
  let buffered = Buffer.alloc(0);
  let killTimer;
  const alarm = setTimeout(failed, readyTimeout);
  function failed() {
    ready.reject(new Error(FAILED));
    stop();
  }
  function stop() {
    if (!stopping && !exited) {
      stopping = true;
      child.kill("SIGTERM");
      killTimer = setTimeout(() => {
        if (!exited) child.kill("SIGKILL");
      }, closeTimeout);
    }
    return closed.promise;
  }
  child.once("error", failed);
  child.once("exit", () => { exited = true; });
  child.once("close", () => {
    exited = true;
    clearTimeout(alarm);
    clearTimeout(killTimer);
    ready.reject(new Error(FAILED));
    closed.resolve();
  });
  child.stderr.on("error", failed);
  child.stderr.on("data", chunk => {
    if (port || stopping) return;
    const end = chunk.indexOf(10);
    const line = end < 0 ? chunk : chunk.subarray(0, end);
    if (buffered.length + line.length > 512) return failed();
    buffered = Buffer.concat([buffered, line]);
    if (end < 0) return;
    const decoded = buffered.toString("utf8").replace(/\r$/, "");
    if (!decoded.startsWith(READY_PREFIX) || !decoded.endsWith(READY_SUFFIX)) return failed();
    const candidate = decoded.slice(READY_PREFIX.length, -READY_SUFFIX.length);
    if (!/^[1-9][0-9]{0,4}$/.test(candidate) || Number(candidate) > 65535) return failed();
    port = Number(candidate);
    clearTimeout(alarm);
    ready.resolve("http://127.0.0.1:" + port + "/");
  });
  return { ready: ready.promise, closed: closed.promise, stop, isOpen: () => !stopping && !exited };
}

function createLauncher({ directory, openPage, showFailure, load = loadProvisioning, start = startSetup, onViewClosed }) {
  let pending;
  let child;
  let view;
  let closed = false;
  async function startView() {
    try {
      const config = await load(directory);
      if (closed || !config) return;
      const run = start(config);
      child = run;
      void run.closed.then(() => {
        if (child !== run) return;
        child = undefined;
        const current = view;
        view = undefined;
        current?.destroy();
      });
      const url = await run.ready;
      if (closed || !run.isOpen()) return;
      const window = await openPage(url);
      if (closed || !run.isOpen()) {
        window.destroy();
        return;
      }
      view = window;
      window.once("closed", () => {
        if (view === window) {
          view = undefined;
          void run.stop().then(() => { if (!closed) onViewClosed?.(); });
        }
      });
      window.show();
    } catch (error) {
      void child?.stop();
      if (!closed) showFailure([PROVISIONING, INVALID_CONFIGURATION].includes(error?.message) ? error.message : FAILED);
    }
  }
  return {
    open() {
      if (closed) return;
      if (view && !view.isDestroyed() && child?.isOpen()) {
        if (view.isMinimized()) view.restore();
        view.focus();
        return;
      }
      if (pending) return pending;
      pending = (async () => {
        // A click immediately after closing waits for the previous listener to stop.
        if (child) await child.stop();
        if (!closed) await startView();
      })().finally(() => { pending = undefined; });
      return pending;
    },
    async close() {
      closed = true;
      const current = view;
      view = undefined;
      current?.destroy();
      await child?.stop();
      await pending;
    },
  };
}

function createDesktopLauncher({ bundledRenderer, packaged, mas, resources, profile, override, dialog, focusedWindow, openPage, restart }) {
  if (!bundledRenderer || mas || (!packaged && !override)) return null;
  const show = (method, options) => {
    const parent = focusedWindow();
    return parent ? dialog[method](parent, options) : dialog[method](options);
  };
  const settings = { override, resources: packaged ? resources : undefined, profile };
  const prepareHost = () => prepareManagedDesktop(settings);
  const launcher = createLauncher({
    openPage,
    onViewClosed() {
      if (!restart) return;
      void prepareHost().then(async managed => {
        if (!managed) return;
        const { response } = await show("showMessageBox", {
          type: "info", message: "Start the managed host?",
          detail: "The signed license and policy allow workspace access. Restart Pilsner to use the managed host.",
          buttons: ["Restart Pilsner", "Later"], defaultId: 0, cancelId: 1,
        });
        if (response === 0) restart();
      }).catch(() => {});
    },
    load: () => desktopProvisioning({
      ...settings, requireDeployment: true,
      async chooseConfiguration() {
        const result = await show("showOpenDialog", {
          title: "Choose the Enterprise configuration from your administrator",
          buttonLabel: "Review Configuration", properties: ["openFile", "dontAddToRecent"],
          filters: [{ name: "Pilsner Enterprise configuration", extensions: ["json"] }],
        });
        return result.canceled ? null : result.filePaths[0];
      },
      async confirmConfiguration({ organization, machine, managementOrigin }) {
        const { response } = await show("showMessageBox", {
          type: "question", buttons: ["Import Configuration", "Cancel"], defaultId: 1, cancelId: 1,
          message: "Set up this machine for " + organization + "?",
          detail: "Machine: " + machine + "\nManagement: " + managementOrigin +
            "\n\nCheck these details with your administrator. Next, paste the separate one-use invitation and choose Activate machine.",
        });
        return response === 0;
      },
    }),
    showFailure: detail => {
      void show("showMessageBox", { type: "warning", message: "Enterprise setup is unavailable", detail }).catch(() => {});
    },
  });
  return { ...launcher, prepareHost, async showManagedUnavailable() {
    const result = await show("showMessageBox", {
      type: "warning", message: "Pilsner could not connect to the managed host",
      detail: MANAGED_UNAVAILABLE, buttons: ["Open Enterprise Setup", "Close"], defaultId: 0, cancelId: 1,
    }).catch(() => null);
    if (result?.response === 0) await launcher.open();
  } };
}

function allowRequest(url, method, type, origin) {
  try {
    const target = new URL(url);
    if (target.origin !== origin || target.username || target.password || target.search || target.hash) return false;
    if (type === "mainFrame") return method === "GET" && target.pathname === "/";
    if (type === "subFrame") return false;
    return (method === "GET" && ["/site.css", "/setup.js", "/setup"].includes(target.pathname)) ||
      (method === "POST" && target.pathname === "/activate");
  } catch { return false; }
}

async function openSetupWindow({ BrowserWindow, session }, url) {
  const origin = new URL(url).origin;
  const isolated = session.fromPartition("pilsner-enterprise-setup-" + randomUUID(), { cache: false });
  await isolated.setProxy({ mode: "direct" });
  isolated.setPermissionCheckHandler(() => false);
  isolated.setPermissionRequestHandler((_contents, _permission, answer) => answer(false));
  isolated.on("will-download", event => event.preventDefault());
  isolated.webRequest.onBeforeRequest((details, answer) => answer({
    cancel: !allowRequest(details.url, details.method, details.resourceType, origin),
  }));
  const view = new BrowserWindow({
    width: 800, height: 700, minWidth: 480, minHeight: 460, title: "Pilsner Enterprise Setup", show: false,
    webPreferences: {
      session: isolated, contextIsolation: true, sandbox: true, nodeIntegration: false,
      webviewTag: false, webSecurity: true, devTools: false,
    },
  });
  view.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
  for (const event of ["will-navigate", "will-frame-navigate", "will-redirect"]) {
    view.webContents.on(event, navigation => navigation.preventDefault());
  }
  view.on("page-title-updated", event => event.preventDefault());
  view.once("closed", () => { void isolated.clearStorageData().catch(() => {}); });
  try {
    await view.loadURL(url);
    return view;
  } catch {
    if (!view.isDestroyed()) view.destroy();
    throw new Error(FAILED);
  }
}

module.exports = { adminConfigDirectory, allowRequest, createDesktopLauncher, createLauncher,
  desktopProvisioning, loadProvisioning, openSetupWindow, prepareManagedDesktop, startSetup };
