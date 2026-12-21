// Exercise the owner-only saved pairing directory against a real daemon and loopback relay.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, expect } from "@playwright/test";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

assert.ok(process.argv[2], "Pass the integrated pilsner executable and its sibling pilsner-relay");
const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
assert.ok(existsSync(join(web, "index.html")), "Build the production workspace app first");
const root = mkdtempSync(join(tmpdir(), "pilsner-paired-hosts-ui-"));
const peer = join(root, "peer");
const viewer = join(root, "viewer");
const env = { PATH: "/usr/bin:/bin", HOME: root, TMPDIR: root, LANG: "C.UTF-8",
  TOKIO_WORKER_THREADS: "2", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" };
const options = { cwd: root, encoding: "utf8", env, timeout: 45000 };
const endpointFile = home => join(home, "runtime/endpoint.json");
const snapshot = home => JSON.parse(readFileSync(endpointFile(home), "utf8"));
function invoke(home, args, input) {
  return JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], { ...options, input }));
}
const view = (...args) => invoke(viewer, args);
const remote = (...args) => invoke(peer, args);
const providers = Object.fromEntries(["codex", "claude", "copilot", "omp", "opencode", "pi"]
  .map(name => [name, { disabled: true, probe: false }]));
let browser;
let relay;
try {
  relay = spawn(join(dirname(binary), "pilsner-relay"), ["--listen", "127.0.0.1:0"], {
    cwd: root, env, stdio: ["ignore", "ignore", "pipe"],
  });
  const [line] = await once(relay.stderr, "data", { signal: AbortSignal.timeout(15000) });
  const address = line.toString().trim().split(/\s+/).at(-1);
  assert.match(address, /^127\.0\.0\.1:[1-9]\d*$/);
  for (const home of [peer, viewer]) {
    mkdirSync(home, { mode: 0o700 });
    writeFileSync(join(home, "config.json"), JSON.stringify({
      listen: "127.0.0.1:0", providers, ...(home === peer ? { relayUrl: "ws://" + address } : {}),
    }), { mode: 0o600 });
  }
  remote("daemon", "start");
  const invitation = remote("daemon", "pair", "--scope", "observe").invitation;
  assert.ok(invitation.startsWith("pilsner-invite-v1."));
  const added = invoke(viewer, ["host", "add", "-", "--name", "fixture", "--label", "Assembly fixture"],
    invitation);
  assert.ok(added.id && added.scope === "observe");
  view("daemon", "start", "--web", web);
  const endpoint = snapshot(viewer);
  const credential = readFileSync(join(viewer, "runtime/local-credential"), "utf8").trim();
  const secrets = [invitation, credential, "pilsner-invite-v1."];
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({ viewport: { width: 1380, height: 900 },
    locale: "en-US", serviceWorkers: "block" });
  const { page, ticketCount } = await desktopOwner(context, endpoint, () => snapshot(viewer), view);
  let leaked = false;
  let routeRequests = 0;
  const probeRequests = [];
  const mutations = [];
  const joins = [];
  let observed = 0;
  let advertised;
  let registrationId;
  let joinInvitation;
  const sockets = new Set();
  const errors = [];
  const scan = text => { leaked ||= secrets.some(secret => text.includes(secret)); };
  page.on("pageerror", error => { errors.push(error.name); scan(error.message); });
  page.on("console", message => scan(message.text()));
  page.on("request", request => scan(request.url()));
  page.on("websocket", ws => {
    sockets.add(ws.url());
    ws.on("framesent", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const { message } = JSON.parse(payload);
      if (message?.type === "hosts.invitation.review.request") {
        // The pasted invitation belongs only in this explicit owner request.
        const { invitation: pasted, ...redacted } = message;
        assert.ok(pasted === joinInvitation, "Expected the explicit invitation review");
        scan(JSON.stringify(redacted));
        joins.push({ type: message.type });
      } else {
        scan(payload);
      }
      if (message?.type === "hosts.invitation.dismiss.request") {
        joins.push({ type: message.type });
      }
      if (message?.type === "hosts.add.request") {
        const { connection, ...fields } = message.input;
        assert.equal(typeof connection, "string");
        assert.ok(connection.length > 0 && connection !== joinInvitation);
        joins.push({ type: message.type, fields });
      }
      if (message?.type === "hosts.list.request" && message.observe === true) observed++;
      if (message?.type === "hosts.probe.request") probeRequests.push(message.registrationId);
      if (message?.type === "hosts.update.request" || message?.type === "hosts.remove.request") {
        mutations.push({ type: message.type, registrationId: message.registrationId,
          ...(message.patch ? { patch: message.patch } : {}) });
      }
      if (message?.type?.startsWith("hosts.route.") || message?.type?.startsWith("hosts.link.")) {
        routeRequests++;
      }
    });
    ws.on("framereceived", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      scan(payload);
      const { message } = JSON.parse(payload);
      if (message?.type === "hosts.list.response") {
        registrationId = message.payload.directory.hosts.find(host => host.serverId === added.id)?.registrationId;
      }
      if (message?.type === "status" && message.payload?.status === "server_info") {
        const features = message.payload.features;
        advertised = {
          paired: features?.pilsnerPairedHosts === true,
          probe: features?.pilsnerPairedHostProbe === true,
          join: features?.pilsnerPairedHostJoin === true,
          full: features?.connectedHosts === true,
        };
      }
    });
  });
  const route = "http://" + endpoint.listen + "/settings/hosts/" + endpoint.serverId + "/devices";
  await page.goto(route);
  // This deliberately empty host shows first-run setup over the Devices view.
  await page.getByText("Skip setup", { exact: true }).click();
  const card = page.getByTestId("devices-connected-hosts-card");
  await expect.poll(() => registrationId, { timeout: 20000 }).toMatch(/^reg_/);
  const row = card.getByTestId("devices-outbound-host-" + registrationId);
  await expect(row).toContainText("Assembly fixture", { timeout: 20000 });
  await expect(row).toContainText("Paired host (on demand)");
  assert.deepEqual(advertised, { paired: true, probe: true, join: true, full: false });
  assert.ok(ticketCount() > 0 && observed > 0);
  // Merely opening the Devices view or expanding the row must not contact the peer.
  assert.equal(routeRequests, 0);
  assert.deepEqual(probeRequests, []);
  await row.getByTestId("devices-outbound-host-" + registrationId + "-toggle").click();
  const check = page.getByRole("button", { name: "Check connection", exact: true });
  await expect(check).toBeVisible();
  assert.deepEqual(probeRequests, []);
  assert.deepEqual(mutations, []);
  await check.click();
  await expect(page.getByText("Reachable", { exact: true })).toBeVisible({ timeout: 25000 });
  assert.deepEqual(probeRequests, [registrationId]);
  await expect(row).toContainText("Paired host (on demand)");

  remote("daemon", "stop");
  await check.click();
  await expect(page.getByText("Could not connect", { exact: true })).toBeVisible({ timeout: 25000 });
  await expect(page.getByText("Reachable", { exact: true })).toHaveCount(0);
  assert.deepEqual(probeRequests, [registrationId, registrationId]);

  view("host", "update", added.id, "--label", "Renamed fixture");
  await expect(row).toContainText("Renamed fixture", { timeout: 15000 });
  await expect(row).not.toContainText("Assembly fixture");

  const button = name => row.getByRole("button", { name, exact: true });
  await button("Rename").click();
  const label = row.getByRole("textbox", { name: "Host label" });
  await expect(label).toHaveValue("Renamed fixture");
  await label.fill("Label from Devices");
  await button("Save").click();
  await expect(row).toContainText("Label from Devices", { timeout: 15000 });
  assert.equal(view("host", "inspect", added.id).label, "Label from Devices");
  await button("Clear label").click();
  await expect(row).not.toContainText("Label from Devices");
  await expect(button("Clear label")).toHaveCount(0);
  assert.equal(view("host", "inspect", added.id).label, null);

  await button("Disable pairing").click();
  await expect(button("Enable pairing")).toBeVisible();
  await expect(check).toHaveCount(0);
  assert.equal(view("host", "inspect", added.id).enabled, false);
  await page.setViewportSize({ width: 390, height: 844 });
  await button("Enable pairing").click();
  await expect(check).toBeVisible();
  assert.equal(view("host", "inspect", added.id).enabled, true);
  assert.deepEqual(probeRequests, [registrationId, registrationId], "Re-enabling must not probe");

  async function forget(accept) {
    const confirmation = page.waitForEvent("dialog").then(async dialog => {
      assert.match(dialog.message(), /only the pairing saved on this machine/i);
      assert.match(dialog.message(), /does not revoke access on the other host/i);
      await (accept ? dialog.accept() : dialog.dismiss());
    });
    await button("Forget pairing").click();
    await confirmation;
  }
  await forget(false);
  await expect(button("Forget pairing")).toBeEnabled();
  assert.ok(view("host", "list").some(host => host.id === added.id));
  assert.equal(mutations.length, 4, "Cancel must not mutate the saved pairing");
  await forget(true);
  await expect(row).toHaveCount(0, { timeout: 15000 });
  assert.ok(!view("host", "list").some(host => host.id === added.id));
  assert.deepEqual(mutations, [
    { type: "hosts.update.request", registrationId, patch: { label: "Label from Devices" } },
    { type: "hosts.update.request", registrationId, patch: { label: null } },
    { type: "hosts.update.request", registrationId, patch: { enabled: false } },
    { type: "hosts.update.request", registrationId, patch: { enabled: true } },
    { type: "hosts.remove.request", registrationId },
  ]);

  remote("daemon", "start");
  const otherServer = snapshot(peer).serverId;
  joinInvitation = remote("daemon", "pair", "--scope", "observe").invitation;
  secrets.push(joinInvitation);
  remote("daemon", "stop");
  const exactButton = name => page.getByRole("button", { name, exact: true });
  async function previewJoin() {
    await exactButton("Add paired host").click();
    const paste = page.getByLabel("Invitation", { exact: true });
    await paste.fill(joinInvitation);
    await exactButton("Review invitation").click();
    await expect(page.getByText("Server ID: " + otherServer, { exact: true })).toBeVisible();
    await expect(page.getByText("Relay: ws://" + address, { exact: true })).toBeVisible();
    await expect(paste).toHaveCount(0);
    assert.ok(!view("host", "list").some(host => host.id === otherServer));
  }
  assert.deepEqual(joins, []);
  await previewJoin();
  await exactButton("Cancel").click();
  await expect(exactButton("Add paired host")).toBeVisible();
  assert.deepEqual(joins.map(entry => entry.type), [
    "hosts.invitation.review.request", "hosts.invitation.dismiss.request",
  ]);
  remote("daemon", "start");
  await previewJoin();
  await page.getByRole("textbox", { name: "Device name", exact: true }).fill("Browser fixture");
  await page.getByRole("textbox", { name: "Local label (optional)", exact: true }).fill("Joined from Devices");
  await exactButton("Confirm pairing").click();
  await expect(card.getByText("Joined from Devices", { exact: true })).toBeVisible({ timeout: 25000 });
  assert.equal(view("host", "inspect", otherServer).label, "Joined from Devices");
  assert.deepEqual(joins.slice(2), [
    { type: "hosts.invitation.review.request" },
    { type: "hosts.add.request", fields: { deviceName: "Browser fixture", label: "Joined from Devices" } },
  ]);

  const storage = await page.evaluate(() => JSON.stringify([localStorage, sessionStorage]));
  scan(storage);
  scan(await page.locator("body").innerText());
  assert.equal(leaked, false, "A saved pairing credential reached browser output or storage");
  assert.equal(routeRequests, 0);
  assert.deepEqual([...sockets], ["ws://" + endpoint.listen + "/ws"]);
  assert.deepEqual(errors, []);
  console.log("PASS: Chromium Devices checked, managed and added paired hosts without routing.");
} finally {
  try {
    await browser?.close();
  } finally {
    try {
      for (const home of [viewer, peer]) {
        if (existsSync(endpointFile(home))) invoke(home, ["daemon", "stop"]);
      }
    } finally {
      if (relay && relay.exitCode === null && relay.signalCode === null) {
        const exited = once(relay, "exit", { signal: AbortSignal.timeout(5000) });
        relay.kill();
        await exited;
      }
      rmSync(root, { recursive: true, force: true });
    }
  }
}
