// A disposable desktop grant, real loopback relay and a second, independent client home.
import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, expect } from "@playwright/test";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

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
async function exercise(address) {
  const home = join(root, address ? "owner" : "offline");
  const workspace = join(root, address ? "api" : "local");
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(workspace);
  const endpointFile = join(home, "runtime/endpoint.json");
  const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
  const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], options));
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    ...(address ? { relayUrl: "ws://" + address } : {}),
    providers: Object.fromEntries(["codex", "claude", "copilot", "omp", "opencode", "pi"]
      .map(name => [name, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  const context = await browser.newContext({
    viewport: { width: 1380, height: 900 }, locale: "en-US", serviceWorkers: "block",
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
      await expect(page.getByTestId("pilsner-pairing-invitation-generate")).toBeVisible();
    };
    await open();
    assert.equal(requests, 0);
    await page.getByTestId("pilsner-pairing-invitation-generate").click();
    if (!address) {
      await expect(page.getByTestId("pilsner-pairing-relay-disabled")).toBeVisible();
      assert.equal(requests, 1);
      assert.ok(!existsSync(join(home, "identities/links/owner.db")));
      return;
    }
    const copy = page.getByTestId("pilsner-pairing-invitation-copy");
    await copy.click();
    await expect.poll(() => page.evaluate(() =>
      typeof window.testInvitation === "string" && window.testInvitation.startsWith("pilsner-invite-v1.")
    )).toBe(true);
    // Redeem on stdin. No invitation is copied to argv, a URL or a test report.
    const input = await page.evaluate(() => window.testInvitation);
    function redeem(directory) {
      const viewer = join(root, directory);
      return spawnSync(binary, ["--home", viewer, "--json", "host", "add", "-", "--name", "Viewer"],
        { ...options, input });
    }
    const viewer = redeem("viewer");
    assert.ok(viewer.status === 0, "The copied invitation could not be redeemed");
    assert.equal(JSON.parse(viewer.stdout).scope, "observe");
    assert.ok(redeem("other").status !== 0, "Invitation was reusable");
    await page.keyboard.press("Escape");
    await expect(copy).toHaveCount(0);
    await open();
    await expect(copy).toHaveCount(0);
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
  const [line] = await once(relay.stderr, "data", { signal: AbortSignal.timeout(15000) });
  const address = line.toString().trim().split(/\s+/).at(-1);
  assert.match(address, /^127\.0\.0\.1:[1-9]\d*$/);
  browser = await chromium.launch({ channel: "chrome", headless: true });
  await exercise(null);
  await exercise(address);
  console.log("PASS: desktop owner invitation, disabled relay, explicit issue, private copy, read-only redemption and reuse refusal");
} finally {
  await browser?.close();
  if (relay.exitCode === null && relay.signalCode === null) {
    const exited = once(relay, "exit");
    relay.kill();
    await exited;
  }
  rmSync(root, { recursive: true, force: true });
}
