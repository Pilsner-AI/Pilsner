const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const { test } = require("node:test");
const fs = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const { verifyInstalledModes } = require("./verify-store-bundle.cjs");
const { prepareEmbeddedProfile } = require("./verify-signed-store.cjs");
const { allowedPermission, externalLink, graphicsStrings, policy, start } = require("./store.cjs");
const config = require("./electron-builder.store.json");
const direct = require("../package.json");

test("Store shell exposes only its own sanitized clipboard writes and HTTPS links", () => {
  assert.equal(allowedPermission("clipboard-sanitized-write", "pilsner-app://workspace/"), true);
  assert.equal(allowedPermission("clipboard-read", "pilsner-app://workspace/"), false);
  assert.equal(allowedPermission("media", "pilsner-app://workspace/"), false);
  assert.equal(allowedPermission("clipboard-sanitized-write", "https://workspace/"), false);
  assert.equal(externalLink("https://pilsner.app/docs"), "https://pilsner.app/docs");
  for (const invalid of ["file:///tmp/test", "ssh://some-host", "http://some-host", "https://u@pilsner.app/"]) {
    assert.equal(externalLink(invalid), null);
  }
  assert(policy.includes("default-src 'none'"));
  assert(!policy.includes("'unsafe-eval'"));
});

test("Store and direct builds have separate entry points and packaging inputs", () => {
  assert.notEqual(config.extraMetadata.main, direct.main);
  assert.deepEqual(config.files, ["macos/store.cjs", "renderer.cjs"]);
  assert.deepEqual(config.extraResources.map(entry => entry.to), ["app-dist", "PrivacyInfo.xcprivacy"]);
  assert.equal(config.publish, null);
});

function bundleFixture(t) {
  const root = fs.mkdtempSync(join(tmpdir(), "pilsner-mac-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const bundle = join(root, "Pilsner.app");
  const contents = join(bundle, "Contents");
  fs.mkdirSync(contents, { recursive: true });
  for (const dir of [bundle, contents]) fs.chmodSync(dir, 0o755);
  return { root, bundle, contents };
}

test("a root-installed Mac app must be traversable, readable and executable for other users", { skip: process.platform === "win32" }, t => {
  const { bundle, contents } = bundleFixture(t);
  const entry = join(contents, "Pilsner");
  fs.writeFileSync(entry, "payload");
  fs.symlinkSync(".", join(contents, "Current"));
  for (const mode of [0o600, 0o640, 0o700, 0o744, 0o754]) {
    fs.chmodSync(entry, mode);
    assert.throws(() => verifyInstalledModes(bundle), /90255/);
  }
  for (const mode of [0o444, 0o644, 0o555, 0o755]) {
    fs.chmodSync(entry, mode);
    verifyInstalledModes(bundle);
  }
  fs.chmodSync(contents, 0o744);
  assert.throws(() => verifyInstalledModes(bundle), /90255/);
  fs.chmodSync(contents, 0o755);
  fs.chmodSync(bundle, 0o700);
  assert.throws(() => verifyInstalledModes(bundle), /90255/);
});

test("signing makes only the embedded profile readable, never a linked input", { skip: process.platform === "win32" }, t => {
  const { root, bundle, contents } = bundleFixture(t);
  const original = join(root, "source.provisionprofile");
  const copy = join(contents, "embedded.provisionprofile");
  fs.writeFileSync(original, "profile", { mode: 0o600 });
  for (const link of [fs.symlinkSync, fs.linkSync]) {
    link(original, copy);
    assert.throws(() => prepareEmbeddedProfile(bundle));
    fs.unlinkSync(copy);
  }
  fs.copyFileSync(original, copy);
  assert.throws(() => verifyInstalledModes(bundle), /90255/);
  prepareEmbeddedProfile(bundle);
  verifyInstalledModes(bundle);
  assert.equal(fs.statSync(original).mode & 0o777, 0o600);
  assert.equal(fs.statSync(copy).mode & 0o777, 0o644);
  assert.deepEqual(fs.readFileSync(copy), fs.readFileSync(original));
});

// Use real temporary profile files and the Store startup path; no Electron, GUI or user profile.
function graphicsFixture(t) {
  const root = fs.mkdtempSync(join(tmpdir(), "pilsner-graphics-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const profile = join(root, "Pilsner Mac");
  const marker = join(profile, "software-rendering-v1");
  fs.mkdirSync(join(root, "app-dist"));
  fs.writeFileSync(join(root, "app-dist/index.html"), "<!doctype html>");
  async function launch({ locales = ["en"], platform = "darwin", dialogFails = false, menuFails = false,
                          choice = 0 } = {}) {
    const app = new EventEmitter();
    const calls = [], messages = [], windows = [];
    let menu;
    Object.assign(app, {
      setName() {},
      setPath(key, value) {
        assert.equal(key, "userData");
        assert.equal(value, profile);
      },
      getPath(key) {
        assert.equal(key, "appData");
        return root;
      },
      getPreferredSystemLanguages: () => locales,
      disableHardwareAcceleration: () => calls.push("software"),
      whenReady: async () => { calls.push("ready"); },
      relaunch: () => assert.fail("unexpected relaunch"),
      quit: () => assert.fail("unexpected quit"),
    });
    const Menu = {
      buildFromTemplate: template => template,
      setApplicationMenu(template) {
        if (menuFails) throw new Error("no native menu");
        menu = template;
      },
    };
    const dialog = { async showMessageBox({ message, buttons, defaultId, cancelId }) {
      messages.push(message);
      if (dialogFails) throw new Error("no native dialog");
      if (buttons) {
        messages.push({ buttons, defaultId, cancelId });
        return { response: choice };
      }
    } };
    class BrowserWindow extends EventEmitter {
      constructor({ webPreferences }) {
        super();
        assert.equal(webPreferences.sandbox, true);
        assert.equal(webPreferences.contextIsolation, true);
        assert.equal(webPreferences.nodeIntegration, false);
        assert.equal(webPreferences.webviewTag, false);
        assert.equal(webPreferences.preload, undefined);
        this.webContents = Object.assign(new EventEmitter(), {
          setWindowOpenHandler() {},
          isDestroyed: () => false,
        });
        windows.push(this);
      }
      isDestroyed() { return false; }
      async loadURL(url) { assert.equal(url, "pilsner-app://workspace/"); }
    }
    const protocol = { handle() {}, registerSchemesAsPrivileged() {} };
    const session = { fromPartition: () => ({
      protocol, setPermissionCheckHandler() {}, setPermissionRequestHandler() {},
    }) };
    await start({ app, Menu, dialog, BrowserWindow, protocol, session }, { platform, resourcesPath: root });
    const gone = (details = {}) => app.emit("child-process-gone", {}, {
      type: "GPU", reason: "abnormal-exit", exitCode: 512, ...details,
    });
    const retry = menu?.[0].submenu.find(item => item.id === "retry-hardware-acceleration");
    if (retry) retry.enabled = true; // Electron MenuItems default to enabled.
    return { app, calls, messages, windows, menu, retry, gone };
  }
  return { root, profile, marker, launch };
}

const macTest = (name, run) => test(name, { skip: process.platform === "win32" }, run);

macTest("a GPU failure selects software only on the next launch and native retry restores the default", async t => {
  const { marker, profile, launch } = graphicsFixture(t);
  const first = await launch();
  assert.deepEqual(first.calls, ["ready"]);
  assert(!first.menu);
  assert.deepEqual(fs.readdirSync(profile), []);
  first.gone();
  first.gone({ reason: "crashed", exitCode: 6 });
  assert.deepEqual(first.calls, ["ready"]);
  assert.deepEqual(first.messages, [graphicsStrings(["en"]).failed]);
  assert.deepEqual(fs.readdirSync(profile), ["software-rendering-v1"]);
  assert.equal(fs.statSync(marker).size, 0);
  assert.equal(fs.statSync(marker).mode & 0o077, 0);

  const safe = await launch({ locales: ["de-DE", "fr-CA"] });
  assert.deepEqual(safe.calls, ["software", "ready"]);
  assert.equal(safe.menu[0].role, "appMenu");
  assert.equal(safe.retry.label, graphicsStrings(["fr"]).retry);
  assert.equal(safe.messages.length, 0);
  safe.retry.click(safe.retry);
  assert.equal(safe.retry.enabled, false);
  assert(!fs.existsSync(marker));
  safe.gone();
  assert.deepEqual(safe.calls, ["software", "ready"]);
  assert.deepEqual(safe.messages, [graphicsStrings(["fr"]).saved]);
  const next = await launch();
  assert.deepEqual(next.calls, ["ready"]);
  assert(!next.menu);
  next.gone({ reason: "crashed", exitCode: 6 });
  assert(fs.existsSync(marker));
});

macTest("unrelated helpers, ordinary termination, and closes never opt into recovery", async t => {
  const { marker, launch } = graphicsFixture(t);
  const first = await launch();
  for (const type of ["Utility", "Zygote", "Sandbox helper", "Unknown"]) first.gone({ type });
  for (const reason of ["clean-exit", "killed", "oom", "memory-eviction", "integrity-failure", "launch-failed"]) {
    first.gone({ reason });
  }
  first.gone({ exitCode: 0 });
  first.gone({ exitCode: undefined });
  first.windows[0].emit("close", {});
  first.gone();
  first.windows[0].emit("closed");
  first.gone();
  assert(!fs.existsSync(marker));
  assert.deepEqual(first.messages, []);
  first.app.emit("activate");
  assert.equal(first.windows.length, 2);
  first.gone();
  assert(fs.existsSync(marker));
});

macTest("teardown and non-Mac launches cannot arm recovery; a canceled quit remains active", async t => {
  const { marker, launch } = graphicsFixture(t);
  for (const event of ["before-quit", "will-quit"]) {
    const run = await launch();
    run.app.emit(event, {});
    run.gone();
    assert(!fs.existsSync(marker));
  }
  const vetoed = await launch();
  vetoed.app.emit("before-quit", { defaultPrevented: true });
  vetoed.windows[0].emit("close", { defaultPrevented: true });
  await Promise.resolve();
  vetoed.gone();
  assert(fs.existsSync(marker));
  const other = await launch({ platform: "linux" });
  assert.deepEqual(other.calls, ["ready"]);
  assert(!other.menu);
  assert.equal(other.app.listenerCount("child-process-gone"), 0);
});

macTest("recovery never consumes or replaces malformed, linked, or shared state", async t => {
  const { root, profile, marker, launch } = graphicsFixture(t);
  fs.mkdirSync(profile, { mode: 0o700 });
  const outside = join(root, "unrelated");
  fs.writeFileSync(outside, "", { mode: 0o600 });
  for (const makeInvalid of [
    () => fs.writeFileSync(marker, "unexpected"),
    () => fs.symlinkSync(outside, marker),
    () => fs.linkSync(outside, marker),
    () => { fs.writeFileSync(marker, ""); fs.chmodSync(marker, 0o644); },
  ]) {
    makeInvalid();
    const before = fs.lstatSync(marker);
    const bad = await launch();
    assert.deepEqual(bad.calls, ["ready"]);
    assert(!bad.menu);
    bad.gone();
    assert.equal(fs.lstatSync(marker).ino, before.ino);
    assert.equal(fs.lstatSync(marker).size, before.size);
    assert.deepEqual(bad.messages, [graphicsStrings(["en"]).error]);
    fs.unlinkSync(marker);
  }
  assert.equal(fs.readFileSync(outside).length, 0);
  fs.chmodSync(profile, 0o777);
  const shared = await launch();
  shared.gone();
  assert(!fs.existsSync(marker));
});

macTest("a failed retry preserves the preference and remains available without restarting", async t => {
  const { marker, launch } = graphicsFixture(t);
  (await launch({ dialogFails: true })).gone();
  const safe = await launch();
  const saved = marker + ".saved";
  fs.renameSync(marker, saved);
  fs.symlinkSync(saved, marker);
  safe.retry.click(safe.retry);
  assert(safe.retry.enabled);
  assert.deepEqual(safe.messages, [graphicsStrings(["en"]).error]);
  assert(fs.lstatSync(marker).isSymbolicLink());
  fs.unlinkSync(marker);
  fs.renameSync(saved, marker);
  safe.retry.click(safe.retry);
  assert(!safe.retry.enabled);
  assert(!fs.existsSync(marker));
});

macTest("a missing native menu cannot block startup or silently retry hardware", async t => {
  const { marker, launch } = graphicsFixture(t);
  (await launch()).gone();
  const words = graphicsStrings(["en"]);
  const keep = await launch({ menuFails: true });
  assert.equal(keep.windows.length, 1);
  assert(fs.existsSync(marker));
  assert.deepEqual(keep.messages, [words.active, {
    buttons: [words.keep, words.retry], defaultId: 0, cancelId: 0,
  }]);
  const retry = await launch({ menuFails: true, choice: 1 });
  assert.equal(retry.windows.length, 1);
  assert(!fs.existsSync(marker));
  assert.equal(retry.messages.at(-1), words.saved);
});

test("native graphics actions use the first supported system language and safe fallback", () => {
  const english = graphicsStrings(["en-US"]);
  assert.match(english.retry, /Hardware Acceleration on Next Launch/);
  for (const locale of ["ar-EG", "es-MX", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU", "zh-Hans-CN"]) {
    const translation = graphicsStrings(["de-DE", locale]);
    for (const [key, value] of Object.entries(english)) {
      assert(translation[key]?.trim());
      assert.notEqual(translation[key], value);
    }
  }
  assert.equal(graphicsStrings(["zh-Hant", "pt-PT"]), english);
  assert.equal(graphicsStrings([]), english);
});
