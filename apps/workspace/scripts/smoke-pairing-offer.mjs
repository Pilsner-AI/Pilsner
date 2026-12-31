// A disposable desktop grant, real loopback relay and a second, independent client home.
import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { chromium, expect } from "@playwright/test";
import { prepareZXingModule, readBarcodes } from "zxing-wasm/reader";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

const require = createRequire(import.meta.url);
prepareZXingModule({
  overrides: { wasmBinary: readFileSync(require.resolve("zxing-wasm/reader/zxing_reader.wasm")) },
});

const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
const root = mkdtempSync(join(tmpdir(), "pilsner-pairing-ui-"));
const env = { PATH: "/usr/bin:/bin", HOME: root, TMPDIR: root, LANG: "C.UTF-8" };
const options = { cwd: root, encoding: "utf8", env, timeout: 45000 };
const relay = spawn(join(dirname(binary), "pilsner-relay"), ["--listen", "127.0.0.1:0"], {
  cwd: root, env, stdio: ["ignore", "ignore", "pipe"],
});
let browser;

async function checkTerminalQr(home) {
  const pair = ["--home", home, "daemon", "pair", "--scope", "observe", "--qr"];
  const unsupported = spawnSync(binary, ["--json", ...pair], options);
  assert.ok(unsupported.status !== 0 && !unsupported.stdout && !unsupported.stderr.includes("pilsner-invite-v1."));
  const rendered = spawnSync(binary, pair, options);
  assert.ok(rendered.status === 0 && !rendered.stderr && !rendered.stdout.includes("pilsner-invite-v1."));
  const rows = rendered.stdout.replace(/\n$/, "").split("\n");
  const columns = rows[0].length;
  assert.ok(columns > 8 && rows.every(row => row.length === columns));
  // Reconstruct the two square pixels in each half-block character. Decode
  // with a separate implementation; never persist or print the resulting image.
  const scale = 6;
  const width = columns * scale;
  const height = rows.length * 2 * scale;
  const data = new Uint8ClampedArray(width * height * 4).fill(255);
  const cells = [" ", "\u2580", "\u2584", "\u2588"];
  for (let y = 0; y < height; y++) {
    const line = Math.floor(y / scale);
    for (let x = 0; x < width; x++) {
      const mask = cells.indexOf(rows[line >> 1][Math.floor(x / scale)]);
      assert.ok(mask >= 0);
      if ((mask & (1 << (line % 2))) === 0) continue;
      const offset = (y * width + x) * 4;
      data.fill(0, offset, offset + 3);
    }
  }
  const [code] = await readBarcodes({ width, height, data }, { formats: ["QRCode"] });
  assert.ok(code?.text.startsWith("pilsner-invite-v1."), "The CLI QR could not be decoded");
  const add = (viewer) => spawnSync(binary, [
    "--home", join(root, viewer), "--json", "host", "add", "-", "--name", "Terminal viewer",
  ], { ...options, input: code.text });
  const redeemed = add("terminal-viewer");
  assert.ok(redeemed.status === 0 && JSON.parse(redeemed.stdout).scope === "observe");
  assert.ok(add("duplicate-viewer").status !== 0, "Reused terminal invitation");
}

async function exercise(address, width = 1380) {
  const home = join(root, address ? "owner-" + width : "offline");
  const workspace = join(root, address ? "api-" + width : "local");
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(workspace);
  const endpointFile = join(home, "runtime/endpoint.json");
  const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
  const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], options));
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    relayEnabled: Boolean(address),
    ...(address ? { relayUrl: "ws://" + address } : {}),
    providers: Object.fromEntries(["codex", "claude", "copilot", "omp", "opencode", "pi"]
      .map(name => [name, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  const context = await browser.newContext({
    viewport: { width, height: 900 }, locale: "en-US", serviceWorkers: "block",
  });

  try {
    cli("daemon", "start", "--web", web);
    cli("workspace", "create", workspace);
    const endpoint = snapshot();
    assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
    const { page } = await desktopOwner(context, endpoint, snapshot, cli);
    // Isolate the clipboard too. Do not replace a developer's clipboard in a test.
    await page.addInitScript(() => {
      Object.defineProperty(navigator, "clipboard", {
        value: {
          writeText: async text => { window.testInvitation = text; },
          readText: async () => window.testInvitation ?? "",
        },
      });
    });
    page.setDefaultTimeout(15000);
    let requests = 0;
    let leaked = false;
    page.on("websocket", ws => ws.on("framesent", ({ payload }) => {
      if (typeof payload === "string" && payload.startsWith("{") &&
          JSON.parse(payload).message?.type === "daemon.get_pairing_offer.request") requests++;
    }));
    page.on("console", message => { leaked ||= message.text().includes("pilsner-invite-v1."); });
    page.on("request", request => { leaked ||= request.url().includes("pilsner-invite-v1."); });
    await page.goto("http://" + endpoint.listen + "/settings/hosts/" + endpoint.serverId + "/devices");
    const open = async () => {
      await page.getByTestId("devices-pair-button").filter({ visible: true }).first().click();
      await page.getByTestId("devices-pilsner-invitation").filter({ visible: true }).first().click();
      if (address) {
        await expect(page.getByTestId("pilsner-pairing-invitation-generate")).toBeVisible();
      } else {
        await expect(page.getByTestId("pilsner-pairing-relay-disabled")).toBeVisible();
      }
    };
    await open();
    assert.equal(requests, 0);
    const qr = page.getByTestId("pilsner-pairing-invitation-qr");
    const toggleQr = page.getByTestId("pilsner-pairing-invitation-qr-toggle");
    if (!address) {
      await expect(toggleQr).toHaveCount(0);
      await expect(qr).toHaveCount(0);
      assert.equal(requests, 0);
      assert.ok(!existsSync(join(home, "identities/links/owner.db")));
      return;
    }
    await page.getByTestId("pilsner-pairing-invitation-generate").click();
    const copy = page.getByTestId("pilsner-pairing-invitation-copy");
    await copy.click();
    await expect.poll(() => page.evaluate(() =>
      typeof window.testInvitation === "string" && window.testInvitation.startsWith("pilsner-invite-v1.")
    )).toBe(true);
    // Redeem on stdin. No invitation is copied to argv, a URL or a test report.
    const input = await page.evaluate(() => window.testInvitation);
    await expect(toggleQr).toBeVisible();
    await expect(qr).toHaveCount(0);
    await toggleQr.click();
    await expect(qr).toBeVisible();
    const box = await qr.boundingBox();
    assert.ok(box && box.width >= 200 && box.x >= 0 && box.x + box.width <= width,
      "The invitation QR must fit and remain scannable");
    try {
      const screenshot = await qr.screenshot({ type: "png" });
      const decoded = await readBarcodes(new Blob([screenshot], { type: "image/png" }), {
        formats: ["QRCode"], maxNumberOfSymbols: 1,
      });
      assert.ok(decoded.length === 1 && decoded[0].text === input,
        "The rendered QR did not decode to the copied invitation");
    } catch {
      // Do not include decoder or screenshot payloads in fixture failures.
      throw new Error("Could not verify the rendered invitation QR");
    }
    await toggleQr.click();
    await expect(qr).toHaveCount(0);
    function redeem(directory) {
      const viewer = join(root, directory + "-" + width);
      return spawnSync(binary, ["--home", viewer, "--json", "host", "add", "-", "--name", "Viewer"],
        { ...options, input });
    }
    const viewer = redeem("viewer");
    assert.ok(viewer.status === 0, "The copied invitation could not be redeemed");
    assert.equal(JSON.parse(viewer.stdout).scope, "observe");
    assert.ok(redeem("other").status !== 0, "Invitation was reusable");
    if (width === 1380) await checkTerminalQr(home);
    await toggleQr.click();
    await expect(qr).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(copy).toHaveCount(0);
    await expect(qr).toHaveCount(0);
    await open();
    await expect(copy).toHaveCount(0);
    await expect(qr).toHaveCount(0);
    assert.equal(requests, 1);
    assert.equal(leaked, false, "A private invitation reached logs or a URL");
    assert.ok(await page.evaluate(() =>
      ![localStorage, sessionStorage].some(store => JSON.stringify(store).includes("pilsner-invite-v1."))
    ), "An invitation reached browser storage");
  } finally {
    await context.close();
    if (existsSync(endpointFile)) cli("daemon", "stop");
  }
}

try {
  const lines = createInterface({ input: relay.stderr });
  const [line] = await once(lines, "line", { signal: AbortSignal.timeout(15000) })
    .finally(() => lines.close());
  const address = line.match(/^pilsner-relay listening on (127\.0\.0\.1:[1-9]\d*)$/)?.[1];
  assert.ok(address, "The disposable relay did not report a loopback address");
  browser = await chromium.launch({ channel: "chrome", headless: true });
  await exercise(null);
  await exercise(address);
  await exercise(address, 390);
  console.log("PASS: desktop owner invitation, disabled relay, private copy, rendered QR and read-only redemption");
} finally {
  await browser?.close();
  if (relay.exitCode === null && relay.signalCode === null) {
    const exited = once(relay, "exit");
    relay.kill();
    await exited;
  }
  rmSync(root, { recursive: true, force: true });
}
