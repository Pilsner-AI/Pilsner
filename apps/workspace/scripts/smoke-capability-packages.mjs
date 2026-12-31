// Exercise reviewed package versions through the production app and an isolated Linux host.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash, generateKeyPairSync, randomUUID, sign } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, expect } from "@playwright/test";
import { DaemonClient } from "@getpaseo/client";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

assert.ok(process.argv[2], "Pass the isolated Pilsner daemon binary");
const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
assert.ok(existsSync(join(web, "index.html")), "Build the production workspace app");
const root = mkdtempSync(join(tmpdir(), "pilsner-package-browser-"));
const home = join(root, "home");
const endpointFile = join(home, "runtime/endpoint.json");
const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
const environment = {
  PATH: "/usr/bin:/bin", HOME: home, TMPDIR: root, LANG: "C.UTF-8",
  GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null", TOKIO_WORKER_THREADS: "2",
};
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: root, env: environment, encoding: "utf8", timeout: 30000,
}));

let browser;
let writer;
let reader;
let phase = "launching the isolated host";
try {
  mkdirSync(home, { mode: 0o700 });
  const password = randomUUID();
  const passwordFile = join(home, "password");
  writeFileSync(passwordFile, password, { mode: 0o600 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    passwordFile,
    providers: Object.fromEntries(["codex", "claude", "copilot", "omp", "opencode", "pi"]
      .map((id) => [id, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  const base = "http://" + endpoint.listen;
  const wsUrl = "ws://" + endpoint.listen + "/ws";
  const credential = readFileSync(join(home, "runtime/local-credential"), "utf8").trim();
  writer = new DaemonClient({
    url: wsUrl, clientId: randomUUID(), clientType: "cli", localCredential: () => credential,
  });
  await writer.connect();
  reader = new DaemonClient({ url: wsUrl, clientId: randomUUID(), clientType: "cli", password });
  await reader.connect();

  async function fixture(name) {
    const directory = join(root, name);
    mkdirSync(directory);
    const { id: workspaceId } = cli("workspace", "create", directory);
    const { id: agentId } = cli("rpc", "agent.create", JSON.stringify({
      workspaceId, provider: "mock", title: name,
    }));
    assert.ok(workspaceId && agentId);
    return { workspaceId, agentId };
  }

  browser = await chromium.launch({ channel: "chrome", headless: true });
  for (const [label, viewport] of [
    ["desktop", { width: 1440, height: 900 }],
    ["compact", { width: 390, height: 844 }],
  ]) {
    phase = label + ": opening packages";
    const workspace = await fixture(label + "-review");
    const context = await browser.newContext({ viewport, locale: "en-US", serviceWorkers: "block" });
    try {
      const { page, ticketCount } = await desktopOwner(context, endpoint, snapshot, cli);
      page.setDefaultTimeout(10000);
      const errors = [];
      page.on("pageerror", error => errors.push(error.name));
      const panel = page.getByRole("dialog").filter({ hasText: "Trusted packages" });
      const open = async () => {
        await page.goto(base);
        const row = page.getByTestId("sidebar-workspace-row-" + endpoint.serverId + ":" + workspace.workspaceId);
        const skip = page.getByText("Skip setup", { exact: true });
        const showSidebar = page.getByRole("button", { name: "Open menu", exact: true });
        await expect.poll(async () =>
          await row.isVisible() || await skip.isVisible() || await showSidebar.isVisible(),
        ).toBe(true);
        if (await skip.isVisible()) await skip.click();
        if (!(await row.isVisible()) && await showSidebar.isVisible()) await showSidebar.click();
        await row.click();
        const workspaceDeck = page.getByTestId("workspace-deck-entry-" + endpoint.serverId + ":" + workspace.workspaceId);
        const menu = workspaceDeck.getByTestId("workspace-header-menu-trigger").filter({ visible: true });
        await menu.click();
        await page.getByTestId("workspace-header-capability-packages").click();
        await expect(panel).toBeVisible();
      };
      await open();
      assert.ok(ticketCount() > 0);
      const name = "python-length";
      const button = name => panel.getByRole("button", { name, exact: true });
      const field = name => panel.getByRole("textbox", { name, exact: true });
      const review = panel.getByRole("checkbox", { name: /reviewed this exact source/ });
      const approve = button("Approve and lock version");
      const source = "print(len(open('input.txt').read()))";
      const sha = "sha256:" + createHash("sha256").update(source).digest("hex");
      const run = button("Run " + name + " v1.0.0");
      const lock = async () => (await writer.getCapabilityPackageLock(workspace.workspaceId)).lock;
      phase = label + ": confirming reviewed source";
      await field("Python package ID").fill(name);
      await field("Python source").fill(source + " ");
      await expect(review).toBeEnabled();
      await field("Python source").press("Tab");
      await expect(review).toBeFocused();
      await page.keyboard.press("Space");
      await expect(review).toBeChecked();
      await field("Python source").fill(source);
      await expect(review).not.toBeChecked();
      await review.click();
      await approve.click();
      await expect(run).toBeVisible();
      assert.equal((await lock()).packages[0].digest, sha);
      await expect(panel.getByText(sha, { exact: true })).toBeVisible();
      phase = label + ": refusing an in-place source change";
      await field("Python source").fill("print(77)");
      await review.click();
      await approve.click();
      await expect(panel.getByRole("alert")).toContainText(/already has different approved source/);
      assert.equal((await lock()).revision, 1);
      phase = label + ": replacing and restoring a reviewed version";
      await field("Python package version").fill("2.0.0");
      await expect(review).not.toBeChecked();
      await review.click();
      await approve.click();
      await expect(button("Run " + name + " v2.0.0")).toBeVisible();
      await expect(run).toHaveCount(0);
      const restore = button("Restore " + name + " v1.0.0");
      await restore.click();
      await button("Cancel").click();
      assert.equal((await lock()).revision, 2);
      await restore.click();
      await button("Confirm restore " + name + " v1.0.0").click();
      await expect(run).toBeVisible();
      const restored = await lock();
      assert.equal(restored.revision, 3);
      assert.equal(restored.packages[0].digest, sha);
      phase = label + ": dispatching the locked source and changing input";
      const input = field("Python worker input");
      const result = panel.getByLabel("Python worker result");
      for (const content of ["one", "four"]) {
        await input.fill(content);
        await expect(result).toHaveCount(0);
        await run.click();
        if (process.env.PILSNER_EXPECT_NESTED_DENIAL === "1") {
          await expect(panel.getByRole("alert")).toContainText("Python worker sandbox is unavailable");
        } else {
          await expect(result).toHaveText(String(content.length));
        }
      }
      phase = label + ": disabling and reloading";
      await button("Disable " + name + " v1.0.0").click();
      await expect(run).toHaveCount(0);
      await expect(button("Enable " + name + " v1.0.0")).toBeVisible();
      await assert.rejects(writer.runPythonPackage({
        workspaceId: workspace.workspaceId, packageId: name, version: "1.0.0",
        operation: { action: "run", input: "disabled", digest: sha },
      }), /not enabled/);
      await open();
      await expect(button("Enable " + name + " v1.0.0")).toBeVisible();
      await expect(run).toHaveCount(0);
      await button("Enable " + name + " v1.0.0").click();
      await expect(run).toBeVisible();
      phase = label + ": enrolling a signer and importing a signed manifest";
      const keys = generateKeyPairSync("ed25519");
      const publicKey = keys.publicKey.export({ format: "der", type: "spki" }).subarray(-32).toString("hex");
      const signed = {
        id: "signed-example", version: "1.0.0", description: "Signed fixture",
        trust: "signed", scope: "workspace", workspaceId: workspace.workspaceId,
        capabilities: ["filesystem:read"], digest: "sha256:" + "c".repeat(64),
        enabled: true, installedAt: "2026-12-29T00:00:00Z", signer: "fixture-release-key",
      };
      const signingPayload = JSON.stringify([
        signed.id, signed.version, signed.description, signed.trust, signed.scope,
        signed.workspaceId, signed.capabilities, signed.digest,
      ]);
      signed.signature = sign(null, Buffer.from(signingPayload), keys.privateKey).toString("hex");
      await assert.rejects(writer.installCapabilityPackage(signed), /not trusted/);
      await assert.rejects(reader.capabilityPackageSigners({
        action: "trust", signer: signed.signer, publicKey,
      }, workspace.workspaceId), /local host owner/);
      await field("Signer ID").fill(signed.signer);
      await field("Signer public key").fill(publicKey);
      await button("Trust key for workspace").click();
      await expect(panel.getByText(publicKey, { exact: true })).toBeVisible();
      await assert.rejects(writer.installCapabilityPackage({ ...signed, description: "forged" }), /did not verify/);
      await field("Signed manifest JSON").fill(JSON.stringify(signed));
      await button("Review signed manifest").click();
      await button("Verify and install").click();
      const signedRow = panel.getByText("signed-example v1.0.0", { exact: true }).locator("..");
      await expect(signedRow).toContainText("Verified signature");
      await expect(button("Disable signed-example v1.0.0")).toBeVisible();
      phase = label + ": revoking a signer and blocking reuse of its package";
      await button("Revoke signer " + signed.signer).click();
      await button("Confirm revoke " + signed.signer).click();
      await expect(signedRow).toContainText("Unverified signature");
      await expect(button("Enable signed-example v1.0.0")).toHaveCount(0);
      await assert.rejects(writer.rollbackCapabilityPackage(signed), /not trusted/);
      await assert.rejects(writer.setCapabilityPackageEnabled(signed), /not trusted/);
      assert.ok(!(await writer.listCapabilityPackages(true, undefined, workspace.workspaceId))
        .packages.some(pkg => pkg.id === signed.id));
      const close = button("Close capability packages");
      await expect(close).toBeInViewport();
      const bounds = await close.boundingBox();
      assert.ok(bounds && bounds.x >= 0 && bounds.x + bounds.width <= viewport.width);
      await close.click();
      await expect(panel).toHaveCount(0);
      assert.deepEqual(errors, []);
      console.log("PASS " + label + ": source review, locked rollback, signer enrollment, verified import, revocation, reload and " +
        (process.env.PILSNER_EXPECT_NESTED_DENIAL === "1" ? "sandbox refusal" : "worker output"));
    } finally {
      await context.close();
    }
  }
} catch (error) {
  console.error("Package fixture failed during " + phase);
  throw error;
} finally {
  try {
    await reader?.close();
    await writer?.close();
    await browser?.close();
    if (existsSync(endpointFile)) cli("daemon", "stop");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}
