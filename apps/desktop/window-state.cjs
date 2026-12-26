const { createHash, randomUUID } = require("node:crypto");
const { mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } = require("node:fs");
const { join } = require("node:path");

const minimum = { width: 420, height: 520 };
const defaults = { width: 1300, height: 870 };
const appId = "app.pilsner.desktop";

function profilePath(root, selectedHome, defaultHome) {
  const profile = join(root, "Pilsner");
  return selectedHome === defaultHome ? profile
    : join(profile, "profiles", createHash("sha256").update(selectedHome).digest("hex"));
}

function windowPlacement(input, workAreas) {
  const validSize = Number.isSafeInteger(input?.width) && Number.isSafeInteger(input?.height);
  const size = validSize ? input : defaults;
  let area = workAreas[0];
  let positioned = false;
  let largest = 0;
  if (validSize && Number.isSafeInteger(input.x) && Number.isSafeInteger(input.y)) {
    for (const candidate of workAreas) {
      const width = Math.min(input.x + input.width, candidate.x + candidate.width) -
        Math.max(input.x, candidate.x);
      const height = Math.min(input.y + input.height, candidate.y + candidate.height) -
        Math.max(input.y, candidate.y);
      if (width >= 100 && height >= 80 && width * height > largest) {
        area = candidate;
        largest = width * height;
        positioned = true;
      }
    }
  }
  const width = Math.min(Math.max(size.width, minimum.width), area?.width ?? defaults.width);
  const height = Math.min(Math.max(size.height, minimum.height), area?.height ?? defaults.height);
  const bounds = { width, height };
  if (positioned) {
    bounds.x = Math.min(Math.max(input.x, area.x), area.x + area.width - width);
    bounds.y = Math.min(Math.max(input.y, area.y), area.y + area.height - height);
  }
  return { bounds, maximized: validSize && input.maximized === true };
}

function createWindowState(profile, workAreas) {
  const path = join(profile, "window-state.json");
  function placement(restore) {
    let state = null;
    if (restore) {
      try {
        const stored = JSON.parse(readFileSync(path, "utf8"));
        if (stored?.version === 1) state = stored.bounds;
      } catch { /* Geometry is optional. */ }
    }
    return windowPlacement(state, workAreas());
  }
  function track(window) {
    let timer;
    let maximized = window.isMaximized();
    function persist() {
      clearTimeout(timer);
      if (window.isDestroyed()) return;
      if (!window.isMinimized() && !window.isFullScreen()) maximized = window.isMaximized();
      const normal = !window.isMaximized() && !window.isMinimized() && !window.isFullScreen();
      const bounds = { ...(normal ? window.getBounds() : window.getNormalBounds()), maximized };
      const temporary = path + "." + randomUUID();
      try {
        mkdirSync(profile, { recursive: true });
        writeFileSync(temporary, JSON.stringify({ version: 1, bounds }) + "\n", { mode: 0o600 });
        renameSync(temporary, path);
      } catch {
        try { rmSync(temporary, { force: true }); } catch {}
      }
    }
    function schedule() {
      if (!window.isMinimized() && !window.isFullScreen()) maximized = window.isMaximized();
      clearTimeout(timer);
      timer = setTimeout(persist, 400);
    }
    for (const event of ["resize", "move", "maximize", "unmaximize"]) window.on(event, schedule);
    window.once("close", persist);
    window.once("closed", () => clearTimeout(timer));
  }
  return { placement, track };
}

function showWhenReady(window, maximized) {
  let shown = false;
  function show() {
    if (shown || window.isDestroyed()) return;
    shown = true;
    window.show();
    if (maximized) window.maximize();
  }
  window.once("ready-to-show", show);
  if (process.platform === "linux") window.webContents.once("did-finish-load", show);
}

module.exports = { appId, createWindowState, minimum, profilePath, showWhenReady, windowPlacement };
