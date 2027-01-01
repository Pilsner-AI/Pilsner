// Run against a compiled pilsner-enterprise; all HTTP traffic stays on loopback.
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { createHash, generateKeyPairSync, randomBytes, sign } from "node:crypto";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as pause } from "node:timers/promises";
import { promisify } from "node:util";

assert.ok(process.argv[2], "Pass the compiled pilsner-enterprise executable");
const binary = resolve(process.argv[2]);
const { chromium } = createRequire(import.meta.url)(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const run = promisify(execFile);
const temp = await mkdtemp(join(tmpdir(), "pilsner-fleet-console-"));
const org = "fleet-fixture";
const machine = "unit-a";
const spare = "unit-b";
const keyId = "browser-fixture";
const administrator = randomBytes(32).toString("hex");
const reader = randomBytes(32).toString("hex");
const { privateKey, publicKey } = generateKeyPairSync("ed25519");
const keyBytes = publicKey.export({ format: "der", type: "spki" }).subarray(-32);
const now = Math.floor(Date.now() / 1000);
const trust = join(temp, "trust.json");
const credentials = join(temp, "credentials.json");
const managementDb = join(temp, "management.sqlite");
const machineDb = join(temp, "machine.sqlite");
const keyFile = join(temp, "machine.key");
const tokenFile = join(temp, "enrollment.token");
const env = { HOME: temp, TMPDIR: temp, LANG: "C.UTF-8", PATH: "/usr/bin:/bin" };
const privateValues = [administrator, reader];

async function privateFile(file, value) {
  await writeFile(file, value, { mode: 0o600, flag: "wx" });
}

function signed(domain, terms) {
  const payload = Buffer.from(JSON.stringify(terms));
  const message = Buffer.concat([Buffer.from("pilsner-enterprise/" + domain + "/v1\0" + keyId + "\0"), payload]);
  const signature = sign(null, message, privateKey).toString("base64url");
  privateValues.push(signature);
  return JSON.stringify({ key_id: keyId, payload: payload.toString("base64url"), signature });
}

function license(revision) {
  return signed("license", {
    schema: 1, license_id: "fleet-browser-license", organization_id: org, revision,
    not_before: now - 60, expires_at: now + 3600, max_machines: revision === 1 ? 3 : 4,
    machine_ids: [machine, spare], revoked: false,
  });
}

function policy(licenseRevision = 1, revision = 1) {
  return signed("policy-lease", {
    schema: 1, organization_id: org, machine_id: machine, license_id: "fleet-browser-license",
    license_revision: licenseRevision, revision, issued_at: now - 20, expires_at: now + 1800, rules: [],
  });
}

async function cli(db, ...args) {
  try {
    const { stdout } = await run(binary, ["--db", db, "--trust-file", trust, ...args], {
      cwd: temp, env, timeout: 15_000,
    });
    return JSON.parse(stdout);
  } catch {
    throw new Error("Enterprise fixture command failed: " + args[0]);
  }
}

async function loopbackPort() {
  const server = createServer();
  await new Promise((ok, fail) => server.once("error", fail).listen(0, "127.0.0.1", ok));
  const port = server.address().port;
  await new Promise((ok, fail) => server.close((error) => error ? fail(error) : ok()));
  return port;
}

let child;
let closed;
let browser;
let origin;
async function startService() {
  for (let attempt = 0; attempt < 3; attempt += 1) {
    const port = await loopbackPort();
    child = spawn(binary, [
      "--db", managementDb, "--trust-file", trust,
      "serve", "--listen", "127.0.0.1:" + port, "--credentials-file", credentials,
    ], { cwd: temp, env, stdio: "ignore" });
    let exited = false;
    child.once("error", () => { exited = true; });
    closed = new Promise((ok) => child.once("close", () => { exited = true; ok(); }));
    const address = "http://127.0.0.1:" + port;
    for (let tick = 0; tick < 100 && !exited; tick += 1) {
      try {
        const response = await fetch(address + "/console", { signal: AbortSignal.timeout(500) });
        const body = await response.text();
        if (response.ok && body.includes("id=\"fleet-results\"") && !exited) return address;
      } catch {
        // The server has not bound the selected port yet.
      }
      await pause(40);
    }
    if (!exited) child.kill("SIGTERM");
    await closed;
  }
  throw new Error("Enterprise fixture did not serve the fleet console");
}

async function http(method, path, body, token) {
  const response = await fetch(origin + path, {
    method,
    signal: AbortSignal.timeout(10_000),
    headers: { "Content-Type": "application/json", ...(token ? { Authorization: "Bearer " + token } : {}) },
    body: JSON.stringify(body),
  });
  assert.ok(response.ok, "Enterprise fixture request failed (HTTP " + response.status + ")");
  return response.json();
}

try {
  await privateFile(trust, JSON.stringify({
    license_keys: { [keyId]: keyBytes.toString("hex") },
    policy_keys: { [keyId]: keyBytes.toString("hex") },
  }));
  await privateFile(credentials, JSON.stringify([
    [org, "administrator", administrator], [org, "reader", reader],
  ].map(([organization_id, role, token]) => ({
    organization_id, role, token_sha256: createHash("sha256").update(token).digest("hex"),
  }))));
  origin = await startService();
  const executablePath = process.env.PILSNER_CHROMIUM_EXECUTABLE;
  browser = await chromium.launch({
    ...(executablePath ? { executablePath } : { channel: "chrome" }),
    headless: true, args: ["--no-proxy-server", "--disable-background-networking"],
  });
  const page = await browser.newPage({ viewport: { width: 1200, height: 850 } });
  page.setDefaultTimeout(7_500);
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.name));
  await page.goto(origin + "/console");
  const scope = page.locator("#scope");
  const inventory = page.getByRole("region", { name: "Machine inventory" });
  const refresh = inventory.getByRole("button", { name: "Refresh fleet" });
  const results = inventory.getByRole("list", { name: "Machines" });
  const row = (id) => results.getByRole("listitem").filter({ has: page.getByText(id, { exact: true }) });
  const notice = (value) => inventory.getByRole("status").getByText(value, { exact: true }).waitFor();
  const denied = "Could not load the fleet inventory. Check your management access and refresh to try again.";

  async function connect(organization, token, connection = scope) {
    await connection.getByLabel("Organization").fill(organization);
    await connection.getByLabel("Machine").fill(machine);
    await connection.getByLabel("Management token").fill(token);
    await connection.getByRole("button", { name: "Connect" }).click();
  }

  async function upload(kind, path) {
    const form = page.locator("#install");
    await form.getByLabel("Document type").selectOption(kind);
    await form.getByLabel("Signed document").setInputFiles(path);
    const method = page.waitForResponse((response) => response.request().method() === "PUT");
    await form.getByRole("button", { name: "Install document" }).click();
    assert.ok((await method).ok(), "Console did not install the signed fixture document");
    await page.locator("#notice").getByText("Signed document installed.", { exact: true }).waitFor();
  }

  await connect(org, administrator);
  await page.locator("#notice").getByText("Connected to " + org + " / " + machine + ".", { exact: true }).waitFor();
  await notice(denied);
  const directory = page.locator("#directory");
  await directory.getByText("Connect and verify a directory", { exact: true }).click();
  const discovery = directory.getByRole("button", { name: "Check SCIM discovery" });
  const scimUrl = directory.getByLabel("Organization SCIM URL");
  assert.equal(await scimUrl.inputValue(), "", "HTTP must not advertise a provisioning URL");
  await discovery.click();
  await directory.getByText("Discovery responds for Users and Groups.", { exact: false }).waitFor();

  const secure = await browser.newPage({ viewport: { width: 390, height: 850 } });
  secure.setDefaultTimeout(7_500);
  secure.on("pageerror", (error) => errors.push(error.name));
  const secureOrigin = "https://console.test";
  // Exercise the browser's HTTPS branch while all API traffic goes to the real loopback service.
  await secure.route(secureOrigin + "/**", async (route) => {
    const { pathname, search } = new URL(route.request().url());
    await route.fulfill({ response: await route.fetch({ url: origin + pathname + search }) });
  });
  await secure.goto(secureOrigin + "/console");
  const secureDirectory = secure.locator("#directory");
  await secureDirectory.getByText("Connect and verify a directory", { exact: true }).click();
  const secureDiscovery = secureDirectory.getByRole("button", { name: "Check SCIM discovery" });
  const secureUrl = secureDirectory.getByLabel("Organization SCIM URL");
  const secureNote = secureDirectory.locator("#scim-note");
  const secureScope = secure.locator("#scope");
  const connected = () => secure.locator("#notice")
    .getByText("Connected to " + org + " / " + machine + ".", { exact: true }).waitFor();
  assert.ok(await secureDiscovery.isDisabled());
  assert.equal(await secureUrl.inputValue(), "");
  await connect(org, administrator, secureScope);
  await connected();
  assert.equal(await secureUrl.inputValue(), secureOrigin + "/v1/organizations/" + org + "/scim/v2");
  assert.equal(await secureUrl.getAttribute("readonly"), "");
  await secureDiscovery.click();
  await secureNote.getByText(/Discovery responds for Users and Groups.*does not test the directory's token/).waitFor();
  await connect(org, reader, secureScope);
  await connected();
  await secureDiscovery.click();
  await secureNote.getByText(/Discovery check failed/).waitFor();
  await connect(org + "-other", administrator, secureScope);
  await secure.locator("#notice.error").waitFor();
  assert.equal(await secureUrl.inputValue(), "");
  assert.ok(await secureDiscovery.isDisabled());
  assert.match(await secureNote.innerText(), /Connect as an organization administrator/);
  await secure.close();
  console.log("PASS Directory panel: HTTP/HTTPS, scoped discovery, reader denial and cleared organization");
  const initial = join(temp, "license-first.json");
  await privateFile(initial, license(1));
  await upload("license", initial);
  assert.equal(await page.locator("#edition").innerText(), "Enterprise");
  await notice("Showing 2 machines for " + org + ".");
  assert.equal(await inventory.locator("#fleet-revision").innerText(), "1");
  assert.equal(await inventory.locator("#fleet-capacity").innerText(), "3");
  assert.equal(await inventory.locator("#fleet-assigned").innerText(), "2");
  assert.equal(await inventory.locator("#fleet-enrolled").innerText(), "0");
  await row(spare).getByText("Not enrolled", { exact: true }).waitFor();

  const path = "/v1/organizations/" + org + "/machines/" + machine;
  const enrollment = await http("POST", path + "/enrollment", { seconds: 120 }, administrator);
  privateValues.push(enrollment.token);
  await privateFile(tokenFile, enrollment.token);
  await cli(machineDb, "machine-key", keyFile);
  const proof = await cli(machineDb, "enrollment-proof", org, machine, "--token-file", tokenFile, "--key-file", keyFile);
  privateValues.push(proof.signature);
  await http("PUT", path + "/enrollment", proof);
  await refresh.click();
  await row(machine).getByText("No current lease", { exact: true }).waitFor();

  const lease = join(temp, "lease-first.json");
  await privateFile(lease, policy());
  await upload("policy", lease);
  await row(machine).getByText("Awaiting fetch", { exact: true }).waitFor();
  assert.equal(await inventory.locator("#fleet-enrolled").innerText(), "1");
  await row(spare).getByText("Not enrolled", { exact: true }).waitFor();

  const fetched = await cli(machineDb, "reconcile-policy", org, machine,
    "--management-origin", origin, "--key-file", keyFile);
  assert.equal(fetched.policy_revision, 1);
  await refresh.click();
  await row(machine).getByText("Served", { exact: true }).waitFor();
  assert.match(await row(machine).filter({ hasText: "Last fetch (UTC)" }).innerText(), /Last fetch \(UTC\)\s+\d{4}-/);

  const renewal = join(temp, "license-second.json");
  await privateFile(renewal, license(2));
  await upload("license", renewal);
  await row(machine).getByText("No current lease", { exact: true }).waitFor();
  assert.equal(await inventory.locator("#fleet-revision").innerText(), "2");
  assert.equal(await inventory.locator("#fleet-capacity").innerText(), "4");

  const batch = join(temp, "rollout.json");
  await privateFile(batch, JSON.stringify({
    license_revision: 2, policies: [{ machine_id: machine, signed: policy(2, 2) }],
  }));
  const first = await cli(managementDb, "fleet", org, "--limit", "1");
  assert.equal(first.next_after, machine);
  const last = await cli(managementDb, "fleet", org, "--after", first.next_after);
  assert.equal(last.machines[0].machine_id, spare);
  assert.equal(last.next_after, null);
  const preview = await cli(managementDb, "rollout-policies", org, batch);
  assert.equal(preview.preview, true);
  assert.deepEqual(preview.machines, [{ machine_id: machine, revision: 2, changed: true }]);
  await page.locator("#rollout-file").setInputFiles(batch);
  await page.getByRole("button", { name: "Preview batch" }).click();
  await page.locator("#rollout-summary").getByText("License revision 2 / 1 to update / 0 unchanged").waitFor();
  assert.deepEqual(await cli(managementDb, "fleet", org, "--limit", "1"), first);
  await page.getByRole("button", { name: "Publish batch" }).click();
  await page.locator("#rollout-summary").getByText("License revision 2 / 1 updated / 0 unchanged").waitFor();
  await row(machine).getByText("Awaiting fetch", { exact: true }).waitFor();
  const replay = await cli(managementDb, "rollout-policies", org, batch, "--apply");
  assert.equal(replay.preview, false);
  assert.deepEqual(replay.machines, [{ machine_id: machine, revision: 2, changed: false }]);
  const renewed = await cli(machineDb, "reconcile-policy", org, machine,
    "--management-origin", origin, "--key-file", keyFile);
  assert.equal(renewed.policy_revision, 2);
  await refresh.click();
  await row(machine).getByText("Served", { exact: true }).waitFor();

  const groupId = "canary";
  const groupPath = "/v1/organizations/" + org + "/machine-groups/" + groupId;
  const groups = page.getByRole("region", { name: "Manage machine groups" });
  const groupStatus = (value) => groups.getByRole("status").getByText(value).waitFor();
  const loadGroup = groups.getByRole("button", { name: "Load group" });
  const saveGroup = groups.getByRole("button", { name: "Save group" });
  const groupMembers = groups.getByLabel("Enrolled machine IDs");
  const rollout = page.getByRole("region", { name: "Roll out signed policies" });
  const previewGroup = rollout.getByRole("button", { name: "Preview batch" });
  const publishGroup = rollout.getByRole("button", { name: "Publish batch" });
  const groupBatch = join(temp, "group-rollout.json");
  await privateFile(groupBatch, JSON.stringify({
    license_revision: 2, policies: [{ machine_id: machine, signed: policy(2, 3) }],
  }));
  await groups.getByLabel("Group ID").fill(groupId);
  await loadGroup.click();
  await groupStatus("Group not found. Save to create it.");
  await groups.getByLabel("Group license revision").fill("2");
  await groupMembers.fill(machine);
  await saveGroup.click();
  await groupStatus("Group canary / revision 1 / 1 machine.");
  await rollout.getByLabel("Rollout target").selectOption("group");
  await rollout.getByLabel("Policy batch").setInputFiles(groupBatch);
  await previewGroup.click();
  await rollout.locator("#rollout-summary").getByText("License revision 2 / 1 to update / 0 unchanged").waitFor();

  const disabled = await http("PUT", groupPath, {
    expected_revision: 1, license_revision: 2, machine_ids: [],
  }, administrator);
  assert.equal(disabled.revision, 2);
  assert.deepEqual(disabled.machine_ids, []);
  const staleReply = page.waitForResponse((response) => response.request().method() === "POST"
    && response.url() === origin + groupPath + "/policy-rollouts");
  await publishGroup.click();
  assert.ok(!(await staleReply).ok(), "Stale group preview was allowed to publish");
  await rollout.getByRole("status").getByText("Could not confirm publication.").waitFor();
  assert.ok(await publishGroup.isDisabled());
  const unchanged = await cli(managementDb, "fleet", org, "--limit", "1");
  assert.equal(unchanged.machines[0].policy_revision, 2, "Stale publish changed machine policy");

  await loadGroup.click();
  await groupStatus("This group is disabled.");
  assert.ok(await previewGroup.isDisabled());
  await groupMembers.fill(machine);
  await saveGroup.click();
  await groupStatus("Group canary / revision 3 / 1 machine.");
  await previewGroup.click();
  await rollout.locator("#rollout-summary").getByText("License revision 2 / 1 to update / 0 unchanged").waitFor();
  await publishGroup.click();
  await rollout.locator("#rollout-summary").getByText("License revision 2 / 1 updated / 0 unchanged").waitFor();
  await row(machine).getByText("Awaiting fetch", { exact: true }).waitFor();
  const grouped = await cli(machineDb, "reconcile-policy", org, machine,
    "--management-origin", origin, "--key-file", keyFile);
  assert.equal(grouped.policy_revision, 3);
  await refresh.click();
  await row(machine).getByText("Served", { exact: true }).waitFor();

  const history = page.getByRole("region", { name: "Machine policy history" });
  await history.getByRole("button", { name: "Load latest revisions" }).click();
  await history.getByRole("button", { name: "Select revision 2" }).click();
  const restore = join(temp, "restore.json");
  await privateFile(restore, JSON.stringify({ expected_revision: 3, source_revision: 2, signed: policy(2, 4) }));
  await history.getByLabel("Signed restore file").setInputFiles(restore);
  await history.getByRole("button", { name: "Preview restore" }).click();
  await history.locator("#restore-note").getByText("Preview: restore revision 2 as revision 4.").waitFor();
  const beforeRestore = await cli(managementDb, "fleet", org, "--limit", "1");
  assert.equal(beforeRestore.machines[0].policy_revision, 3);
  await history.getByRole("button", { name: "Install restored policy" }).click();
  await history.locator("#restore-note").getByText("Restored policy installed as revision 4.").waitFor();
  await history.getByText("Restored from revision 2").waitFor();
  const restored = await cli(machineDb, "reconcile-policy", org, machine,
    "--management-origin", origin, "--key-file", keyFile);
  assert.equal(restored.policy_revision, 4);

  const holds = page.getByRole("region", { name: "Audit preservation holds" });
  const holdStatus = (value) => holds.getByRole("status").getByText(value, { exact: true }).waitFor();
  const holdRows = holds.getByRole("list", { name: "Preservation holds" });
  const holdRow = (caseId) => holdRows.getByRole("listitem").filter({
    has: page.getByText(caseId, { exact: true }),
  });
  const holdForm = holds.getByRole("group", { name: "Place a hold" });
  const place = holdForm.getByRole("button", { name: "Place hold" });
  const apiHolds = "/v1/organizations/" + org + "/audit-holds";
  const fields = async (caseId, first, last = "") => {
    await holdForm.getByLabel("Case ID").fill(caseId);
    await holdForm.getByLabel("First sequence").fill(first);
    await holdForm.getByLabel("Last sequence (optional)").fill(last);
    await place.click();
  };
  await holdStatus("No preservation holds for " + org + " on this page.");
  await fields("case-one", "5", "4");
  await holdStatus("Enter positive whole sequences. The last sequence must be at least the first.");
  assert.deepEqual(await http("GET", apiHolds, undefined, administrator), []);

  await fields("case-one", "1", "9223372036854775807");
  await holdStatus("Hold case-one is active for " + org + ".");
  await holdRow("case-one").getByText("9223372036854775807", { exact: true }).waitFor();
  await fields("case-two", "1");
  await holdStatus("Hold case-two is active for " + org + ".");
  await holdRow("case-two").getByText("No upper limit", { exact: true }).waitFor();
  await fields("case-one", "2", "3");
  await holdStatus("That case ID is already used with a different range or was released. Use a new case ID.");
  await holdRow("case-one").getByText("9223372036854775807", { exact: true }).waitFor();

  await page.setViewportSize({ width: 390, height: 780 });
  assert.ok(await holds.evaluate((panel) => panel.scrollWidth <= panel.clientWidth), "Holds overflow at mobile width");
  const releaseOne = holdRow("case-one").getByRole("button", { name: "Release hold case-one" });
  await releaseOne.focus();
  await page.keyboard.press("Enter");
  const keep = holds.getByRole("button", { name: "Keep hold" });
  assert.ok(await keep.evaluate((button) => button === document.activeElement));
  await holds.getByText("Overlapping holds continue to apply.", { exact: false }).waitFor();
  await page.keyboard.press("Enter");
  assert.ok(await releaseOne.evaluate((button) => button === document.activeElement));
  assert.equal((await http("GET", apiHolds + "/case-one", undefined, administrator)).released_at, null);

  await releaseOne.click();
  await holds.getByRole("button", { name: "Release selected hold" }).click();
  await holdStatus("Hold case-one released for " + org + ".");
  await holdRow("case-one").getByText("Released", { exact: true }).waitFor();
  await holdRow("case-two").getByText("Active", { exact: true }).waitFor();
  assert.notEqual((await http("GET", apiHolds + "/case-one", undefined, administrator)).released_at, null);
  assert.equal((await http("GET", apiHolds + "/case-two", undefined, administrator)).released_at, null);

  // Two pages let the operator browse all cases without fetching an unbounded list.
  for (let i = 0; i < 24; i += 1) {
    await http("PUT", apiHolds + "/extra-" + String(i).padStart(2, "0"), { first_sequence: 1 }, administrator);
  }
  await holds.getByRole("button", { name: "Refresh holds" }).click();
  await holdStatus("Showing 25 holds for " + org + ".");
  await holds.getByRole("button", { name: "Next holds page" }).click();
  await holdStatus("Showing 1 hold for " + org + ".");
  await holdRow("extra-23").getByText("Active", { exact: true }).waitFor();
  await holds.getByRole("button", { name: "First holds page" }).click();
  await holdStatus("Showing 25 holds for " + org + ".");

  await connect(org, reader);
  await holdStatus("An administrator token for " + org + " is required to manage holds.");
  assert.ok(await place.isDisabled());
  assert.equal(await holdRows.getByRole("listitem").count(), 0);
  await notice("Showing 2 machines for " + org + ".");
  await connect("denied-organization", reader);
  await notice(denied);
  await holdStatus("An administrator token for denied-organization is required to manage holds.");
  assert.ok(await place.isDisabled());
  assert.equal(await holdRows.getByRole("listitem").count(), 0);
  assert.equal(await results.getByRole("listitem").count(), 0);
  assert.ok(await inventory.locator("#fleet-summary").isHidden());
  assert.deepEqual(await page.evaluate(() => [localStorage.length, sessionStorage.length]), [0, 0]);
  const text = await page.locator("body").innerText();
  assert.ok(privateValues.every((secret) => !text.includes(secret)), "Console exposed fixture credentials or proof");
  assert.deepEqual(errors, []);
  console.log("PASS live audit holds: scope, exact 64-bit range, invalid and conflicting input, keyboard confirmation, overlap, paging and mobile layout");
  console.log("PASS live fleet console: license installation, seat use, renewal, signed rollouts, group revision fencing and denied scope");
} finally {
  await browser?.close();
  if (child && child.exitCode === null && child.signalCode === null) child.kill("SIGTERM");
  await closed;
  await rm(temp, { recursive: true, force: true });
}
