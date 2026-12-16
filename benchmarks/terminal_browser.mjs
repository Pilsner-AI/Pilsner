// End-to-end input to xterm's DOM renderer on a real, isolated Rust host.
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const require = createRequire(new URL("../apps/workspace/package.json", import.meta.url));
const { chromium } = require(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const [root, count, streams] = process.argv.slice(2);
const { listen } = JSON.parse(readFileSync(join(root, "home/runtime/endpoint.json"), "utf8"));
assert.match(listen, /^127\.0\.0\.1:\d+$/);
const base = "http://" + listen;
const browser = await chromium.launch({
  executablePath: process.env.PILSNER_BROWSER_PATH ?? "/usr/bin/google-chrome",
  args: ["--disable-webgl", "--disable-crash-reporter"],
  headless: true,
});
const errors = [];
try {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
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
  page.on("websocket", socket => socket.on("framereceived", ({ payload }) => {
    if (typeof payload === "string" && payload.includes('"agent_stream"')) streamFrames++;
  }));
  page.setDefaultTimeout(30000);
  page.on("pageerror", () => errors.push("uncaught page error"));
  await page.route("**/*", route =>
    route.request().url().startsWith(base + "/") ? route.continue() : route.abort());
  await page.goto(base);
  await page.getByText("Direct connection", { exact: true }).first().click();
  await page.locator('input[type="url"]').fill("127.0.0.1");
  await page.getByPlaceholder("7878").fill(listen.split(":")[1]);
  await page.locator('input[type="password"]').first().fill(readFileSync(join(root, "home/pw"), "utf8"));
  await page.getByText("Connect", { exact: true }).last().click();
  const sidebar = page.locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: "Timing session", visible: true });
  await sidebar.first().click();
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
  if (Number(streams)) {
    writeFileSync(join(root, "begin"), "", { flag: "wx" });
    await delay(750);
  }

  const samples = [];
  const warmups = 8;
  let startFrames;
  for (let index = 0; index < Number(count) + warmups; index++) {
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
          // The DOM update and the next frame opportunity are separate observations.
          requestAnimationFrame(() => {
            clearTimeout(timer);
            resolve({
              toSendMs: sent - start, roundTripMs: received - sent,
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
    await page.keyboard.press(key);
    const timing = await page.evaluate(() => window.pilsnerEcho);
    if (index >= warmups) samples.push({ gapMs, ...timing });
    if (index === warmups - 1) {
      startFrames = streamFrames;
      writeFileSync(join(root, "measuring"), process.hrtime.bigint().toString(), { flag: "wx" });
    }
  }
  writeFileSync(join(root, "measured"), process.hrtime.bigint().toString(), { flag: "wx" });
  const measuredFrames = streamFrames - startFrames;
  await page.keyboard.press("0");
  await rows.getByText("PULSE_DONE", { exact: false }).first().waitFor();
  if (Number(streams)) {
    await delay(350);
    writeFileSync(join(root, "end"), "", { flag: "wx" });
  }
  assert.deepEqual(errors, []);
  console.log(JSON.stringify({
    browser: browser.version(), renderer: "xterm-dom", viewport: page.viewportSize(),
    warmups, streams: Number(streams), streamFrames, measuredFrames, samples,
  }));
} finally {
  await browser.close();
}
