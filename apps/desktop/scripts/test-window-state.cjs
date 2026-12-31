const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const { readFileSync, mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const { test } = require("node:test");
const { appId, createWindowState, profilePath, showWhenReady, windowPlacement } =
  require("../window-state.cjs");

test("the desktop profile and package retain the Pilsner identity", () => {
  const config = readFileSync(join(__dirname, "../electron-builder.yml"), "utf8");
  assert.equal(require("../package.json").version, require("../../workspace/package.json").version,
    "The desktop package must ship the shared Pilsner release version");
  assert.equal(appId, "app.pilsner.desktop");
  assert.match(config, /^appId: app\.pilsner\.desktop$/m);
  assert.match(config, /^  desktopName: app\.pilsner\.desktop\.desktop$/m);
  assert.equal(profilePath("/app-data", "/default", "/default"), "/app-data/Pilsner");
  assert.notEqual(profilePath("/app-data", "/one", "/default"), profilePath("/app-data", "/two", "/default"));
});

test("placement preserves usable secondary displays and recovers an unplugged monitor", () => {
  const primary = { x: 0, y: 0, width: 1440, height: 900 };
  const external = { x: -1024, y: -200, width: 1024, height: 768 };
  const saved = { x: -900, y: -130, width: 1200, height: 1070, maximized: true };
  assert.deepEqual(windowPlacement(saved, [primary, external]), {
    bounds: { x: -1024, y: -200, width: 1024, height: 768 }, maximized: true,
  });
  assert.deepEqual(windowPlacement({ ...saved, x: -2200 }, [primary]), {
    bounds: { width: 1200, height: 900 }, maximized: true,
  });
  assert.deepEqual(windowPlacement({ width: 1, height: 2, x: 10 }, [primary]), {
    bounds: { width: 420, height: 520 }, maximized: false,
  });
});

test("corrupt geometry is optional, and close saves normal bounds while maximized", () => {
  const root = mkdtempSync(join(tmpdir(), "window-state-test-"));
  try {
    const store = createWindowState(root, () => [{ x: 0, y: 0, width: 1440, height: 900 }]);
    writeFileSync(join(root, "window-state.json"), "{");
    assert.deepEqual(store.placement(true), { bounds: { width: 1300, height: 870 }, maximized: false });
    const win = new EventEmitter();
    const normal = { x: 100, y: 100, width: 800, height: 650 };
    Object.assign(win, {
      isDestroyed: () => false, isMinimized: () => false, isMaximized: () => true,
      isFullScreen: () => false, getNormalBounds: () => normal,
      getBounds: () => ({ x: 0, y: 0, width: 1440, height: 900 }),
    });
    store.track(win);
    win.emit("maximize");
    win.emit("close");
    win.emit("closed");
    assert.deepEqual(store.placement(true), { bounds: normal, maximized: true });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("paint and Linux fallback can reveal a window only once", () => {
  const win = new EventEmitter();
  const calls = [];
  Object.assign(win, {
    webContents: new EventEmitter(), isDestroyed: () => false,
    show: () => calls.push("show"), maximize: () => calls.push("maximize"),
  });
  showWhenReady(win, true);
  if (process.platform === "linux") win.webContents.emit("did-finish-load");
  win.emit("ready-to-show");
  assert.deepEqual(calls, ["show", "maximize"]);
});
