// End-to-end input to xterm's DOM renderer on a real, isolated Rust host.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { createRequire } from "node:module";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { isAbsolute, join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const require = createRequire(new URL("../apps/workspace/package.json", import.meta.url));
const { chromium, _electron } = require(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const [root, count, streams] = process.argv.slice(2);
const home = join(root, "home");
const typing = existsSync(join(root, "Timing/typing-trial"));
const { listen, serverId } = JSON.parse(readFileSync(join(home, "runtime/endpoint.json"), "utf8"));
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
const base = "http://" + listen;
const websocket = "ws://" + listen + "/ws";
const packaged = process.env.PILSNER_TEST_DESKTOP;
const pixelHelper = process.env.PILSNER_TERMINAL_PIXEL;
const appUrl = "pilsner-app://workspace/";
const displayArgs = ["--disable-webgl", "--disable-crash-reporter"];
let application;
let browser;
let sampler;
const errors = [];
async function observePixel(page, rows, helper) {
  assert.ok(isAbsolute(helper));
  let bounds;
  if (packaged) {
    const nativeWindow = await application.browserWindow(page);
    bounds = await nativeWindow.evaluate(view => view.getContentBounds());
    await nativeWindow.dispose();
  } else {
    const geometry = await page.evaluate(() => ({
      x: screenX, y: screenY, width: innerWidth, height: innerHeight,
      outerWidth, outerHeight, scale: devicePixelRatio,
    }));
    assert.ok(geometry.x === 0 && geometry.y === 0 && geometry.scale === 1 &&
      geometry.width === geometry.outerWidth && geometry.outerHeight >= geometry.height,
    "Expected undecorated Chromium window on private Xvfb");
    // On raw Xvfb, Chromium is the only window and its own toolbar is above the content.
    // The sampler must independently find the initial marker at the resulting position.
    bounds = { x: 0, y: geometry.outerHeight - geometry.height };
  }
  const coords = await rows.evaluate((screen, bounds) => {
    const marker = Array.from(screen.querySelectorAll("span"))
      .find(el => getComputedStyle(el).backgroundColor === "rgb(51, 153, 255)");
    if (!marker) throw new Error("Initial terminal color marker missing");
    const { x, y, width, height } = marker.getBoundingClientRect();
    return [bounds.x + x + width / 2, bounds.y + y + height / 2]
      .map(v => String(Math.floor(v * window.devicePixelRatio)));
  }, bounds);
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Performance.enable");
  const { metrics } = await cdp.send("Performance.getMetrics");
  const origin = metrics.find(m => m.name === "NavigationStart").value * 1000;
  await cdp.detach();
  // Chromium NavigationStart and the Linux sampler share CLOCK_MONOTONIC.
  const before = Number(process.hrtime.bigint()) / 1e6;
  const now = origin + await page.evaluate(() => performance.now());
  assert.ok(now >= before - 1 && now <= Number(process.hrtime.bigint()) / 1e6 + 1,
    "Renderer and sampler clock origins disagree");
  sampler = spawn(helper, coords, {
    env: { ...process.env, PILSNER_TEST_XVFB: "1" }, stdio: ["pipe", "pipe", "inherit"],
  });
  const lines = createInterface({ input: sampler.stdout })[Symbol.asyncIterator]();
  assert.equal((await lines.next()).value, "ready");
  async function read(color) {
    sampler.stdin.write(color + "\n");
    const { value } = await lines.next();
    assert.match(value ?? "", /^[0-9]+$/, "Xvfb marker failed to appear");
    return Number(value) / 1e6 - origin;
  }
  await read("3399ff");
  return read;
}
try {
  let page;
  let chromiumVersion;
  let electronVersion = null;
  if (packaged) {
    assert.ok(isAbsolute(packaged), "Packaged desktop executable path must be absolute");
    assert.ok(/^srv_[a-f0-9]{32}$/.test(serverId), "Invalid fixture server identity");
    const env = {
      ...process.env,
      PILSNER_DESKTOP_LOCAL: "1",
      PILSNER_HOME: home,
      TMPDIR: root,
    };
    delete env.PILSNER_DESKTOP_RENDERER;
    delete env.PILSNER_DESKTOP_CLI;
    for (const name of ["HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME",
      "XDG_STATE_HOME", "XDG_RUNTIME_DIR"]) {
      env[name] = join(root, "electron-" + name.toLowerCase());
      mkdirSync(env[name], { mode: 0o700 });
    }
    application = await _electron.launch({
      executablePath: packaged,
      env,
      args: [
        ...displayArgs, "--disable-background-networking", "--no-proxy-server",
        ...(process.env.PILSNER_TEST_DESKTOP_NO_SANDBOX === "1" ? ["--no-sandbox"] : []),
      ],
      timeout: 45000,
    });
    page = await application.firstWindow();
    const versions = await application.evaluate(({ app }) => ({
      packaged: app.isPackaged,
      electron: process.versions.electron,
      chromium: process.versions.chrome,
    }));
    assert.ok(versions.packaged && versions.electron && versions.chromium,
      "Expected the packaged Electron runtime");
    electronVersion = versions.electron;
    chromiumVersion = versions.chromium;
  } else {
    const args = pixelHelper
      ? [...displayArgs, "--ozone-platform=x11", "--force-device-scale-factor=1",
        "--window-position=0,0", "--window-size=1440,900"]
      : displayArgs;
    browser = await chromium.launch({
      executablePath: process.env.PILSNER_BROWSER_PATH ?? "/usr/bin/google-chrome",
      args,
      headless: !pixelHelper,
    });
    page = await browser.newPage({ viewport: pixelHelper ? null : { width: 1440, height: 900 } });
    chromiumVersion = browser.version();
  }
  page.setDefaultTimeout(30000);
  await page.addInitScript(() => {
    // Observe the controlled terminal socket before the app's message handler.
    // Match the actual channel and sequence, since agent updates use this socket too.
    const decoder = new TextDecoder();
    window.WebSocket = class extends WebSocket {
      constructor(...args) {
        super(...args);
        this.addEventListener("message", ({ data }) => {
          if (typeof data === "string" && data.includes('"subscribe_terminal_response"')) {
            const message = JSON.parse(data).message;
            if (message?.type === "subscribe_terminal_response") this.terminal = message.payload;
          }
          const probe = window.pilsnerTerminalProbe;
          if (probe?.socket !== this || !(data instanceof ArrayBuffer)) return;
          const frame = new Uint8Array(data);
          if (frame[0] !== 1 || frame[1] !== probe.slot) return;
          const arrival = performance.now();
          probe.tail = (probe.tail + decoder.decode(frame.subarray(2))).slice(-128);
          if (probe.tail.includes(probe.expected)) probe.received ??= arrival;
        });
      }
      send(data) {
        const probe = window.pilsnerTerminalProbe;
        if (probe && typeof data === "string" && data.includes('"terminal_input"')) {
          const { message } = JSON.parse(data);
          if (message?.terminalId === this.terminal?.terminalId && message?.message?.data === probe.key) {
            probe.socket = this;
            probe.slot = this.terminal.slot;
            probe.sent = performance.now();
          }
        }
        return super.send(data);
      }
    };
  });
  let streamFrames = 0;
  let verifiedServer = false;
  let wrongServer = false;
  page.on("websocket", socket => socket.on("framereceived", ({ payload }) => {
    if (typeof payload !== "string") return;
    if (payload.includes('"agent_stream"')) streamFrames++;
    if (!packaged || socket.url() !== websocket || !payload.includes('"server_info"')) return;
    const frame = JSON.parse(payload);
    if (frame.type !== "session" || frame.message?.type !== "status" ||
        frame.message.payload?.status !== "server_info") return;
    if (frame.message.payload.serverId === serverId) verifiedServer = true;
    else wrongServer = true;
  }));
  page.on("pageerror", () => errors.push("uncaught page error"));
  await page.route("**/*", route => {
    const url = route.request().url();
    return url.startsWith(base + "/") || (packaged && url.startsWith(appUrl))
      ? route.continue() : route.abort();
  });
  if (packaged) {
    await page.routeWebSocket(url => url.href !== websocket, route => route.close());
    await page.waitForURL(url => url.href.startsWith(appUrl));
    // The first window may already have loaded; reload it with the socket probe installed.
    await page.reload();
    const localConnection = await page.evaluate(target =>
      window.__PASEO_INITIAL_DAEMON_CONNECTION__?.listen === target &&
      window.pilsnerLocalHost?.current() === target, listen);
    assert.ok(localConnection, "Desktop preload is not connected to the fixture listener");
  } else {
    await page.goto(base);
    await page.getByTestId("welcome-direct-connection").click();
    await page.locator('input[type="url"]').fill("127.0.0.1");
    await page.getByPlaceholder("7878").fill(listen.split(":")[1]);
    await page.locator('input[type="password"]').first().fill(readFileSync(join(home, "pw"), "utf8"));
    await page.getByText("Connect", { exact: true }).last().click();
  }
  const sidebar = page.locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: "Timing session", visible: true });
  await sidebar.first().click();
  if (packaged) {
    assert.ok(verifiedServer && !wrongServer, "Desktop socket did not identify the fixture host");
  }
  await page.getByTestId("workspace-new-tab-button").filter({ visible: true }).first().click();
  await page.getByTestId("workspace-new-tab-menu-terminal").filter({ visible: true }).first().click();
  const surface = page.getByTestId("terminal-surface").filter({ visible: true }).first();
  await surface.waitFor();
  const rows = surface.locator(".xterm-rows");
  await rows.waitFor();
  await surface.click();
  await page.keyboard.type("python3 -I -B pulse.py");
  await page.keyboard.press("Enter");
  await rows.getByText("PULSE_READY", { exact: false }).first().waitFor();
  const pixel = pixelHelper ? await observePixel(page, rows, pixelHelper) : null;
  if (Number(streams)) {
    writeFileSync(join(root, "begin"), "", { flag: "wx" });
    await delay(750);
  }

  const samples = [];
  const warmups = 8;
  let startFrames;
  for (let index = 0; index < Number(count) + warmups; index++) {
    if (typing) {
      await page.keyboard.press(".");
      await pixel("3399ff");
      await delay(25);
    }
    // Sweep frame phases instead of always injecting the next key just after rAF.
    const gapMs = (index * 7) % 17;
    if (gapMs) await delay(gapMs);
    const key = "qwertyuiopasdfghjklzxcvbnm"[index % 26];
    const expected = "K" + String(index).padStart(5, "0") + ":" + key + ";";
    await rows.evaluate((screen, { key, expected }) => {
      window.pilsnerEcho = new Promise((resolve, reject) => {
        let start;
        const timer = setTimeout(() => {
          observer.disconnect();
          document.removeEventListener("keydown", onKey, true);
          reject(new Error("No matching terminal echo for " + expected));
        }, 5000);
        const observer = new MutationObserver(() => {
          if (start === undefined || !screen.textContent.includes(expected)) return;
          const domMs = performance.now() - start;
          observer.disconnect();
          const { sent, received } = window.pilsnerTerminalProbe;
          delete window.pilsnerTerminalProbe;
          if (!(start <= sent && sent <= received && received - start <= domMs)) {
            clearTimeout(timer);
            reject(new Error("Missing or unordered terminal socket events for " + expected));
            return;
          }
          // DOM mutation and the next frame opportunity do not measure presentation.
          requestAnimationFrame(() => {
            clearTimeout(timer);
            resolve({
              start, toSendMs: sent - start, roundTripMs: received - sent,
              renderMs: domMs - (received - start), domMs, nextFrameMs: performance.now() - start,
            });
          });
        });
        function onKey(event) {
          if (event.key !== key) return;
          start = performance.now();
          window.pilsnerTerminalProbe = { key, expected, tail: "" };
          document.removeEventListener("keydown", onKey, true);
        }
        observer.observe(screen, { subtree: true, childList: true, characterData: true });
        document.addEventListener("keydown", onKey, true);
      });
    }, { key, expected });
    const [shown, timing] = await Promise.all([
      pixel?.(index % 2 ? "e15242" : "0eac69"),
      page.keyboard.press(key).then(() => page.evaluate(() => window.pilsnerEcho)),
    ]).catch(error => {
      throw new Error("Terminal echo measurement failed at " + expected, { cause: error });
    });
    if (pixel) {
      timing.pixelMs = shown - timing.start;
      assert.ok(timing.pixelMs >= timing.domMs - 1, "Stale terminal marker");
    }
    delete timing.start;
    if (index >= warmups) samples.push({ gapMs, ...timing });
    if (index === warmups - 1) {
      startFrames = streamFrames;
      writeFileSync(join(root, "measuring"), process.hrtime.bigint().toString(), { flag: "wx" });
    }
  }
  writeFileSync(join(root, "measured"), process.hrtime.bigint().toString(), { flag: "wx" });
  const measuredFrames = streamFrames - startFrames;
  if (typing) await page.keyboard.press(".");
  await page.keyboard.press("0");
  await rows.getByText("PULSE_DONE", { exact: false }).first().waitFor();
  if (Number(streams)) {
    await delay(350);
    writeFileSync(join(root, "end"), "", { flag: "wx" });
  }
  assert.deepEqual(errors, []);
  if (packaged) assert.ok(!wrongServer, "Desktop socket changed host identity");
  const viewport = await page.evaluate(() => ({ width: innerWidth, height: innerHeight }));
  console.log(JSON.stringify({
    client: packaged ? "electron" : "chromium", browser: chromiumVersion, electron: electronVersion,
    renderer: "xterm-dom", viewport, warmups, streams: Number(streams),
    streamFrames, measuredFrames, samples,
  }));
} finally {
  sampler?.stdin.end();
  sampler?.kill();
  if (application) await application.close();
  if (browser) await browser.close();
}
