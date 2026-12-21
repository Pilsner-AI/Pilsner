import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { once } from "node:events";

const { chromium } = createRequire(import.meta.url)(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const start = 1_800_000_000;
const alphaToken = "synthetic-alpha-credential";
const betaToken = "synthetic-beta-credential";
const calls = [];
const unauthorized = [];
const batches = [];
const rawPolicy = "synthetic-raw-signed-policy";
const batch = (machine) => JSON.stringify({
  license_revision: 7, policies: [{ machine_id: machine, signed: rawPolicy }],
}, null, 2);
let rolloutOutcome = 200;
let latestPolicy = 3;
let restoreStatus = 200;
const restores = [];
let savedGroup;
const groupWrites = [];
let delayGroup = false;
let heldGroup;
let holdPreview = false;
let pendingPreview;
const types = new Map([
  ["/console", ["index.html", "text/html"]],
  ["/console/site.css", ["site.css", "text/css"]],
  ["/console/app.js", ["app.js", "text/javascript"]],
]);

function machine(machine_id, state) {
  return {
    machine_id, state,
    enrolled_at: state === "unenrolled" ? null : start - 600,
    policy_revision: ["served", "pending"].includes(state) ? 4 : null,
    policy_expires_at: ["served", "pending"].includes(state) ? start + 100 : null,
    last_fetch_at: state === "served" ? start - 150 : null,
    last_fetched_license_revision: state === "served" ? 7 : null,
    last_fetched_policy_revision: state === "served" ? 4 : null,
  };
}

const first = Array.from({ length: 25 }, (_, index) => machine(
  "Alpha-" + String(index + 1).padStart(2, "0"),
  ["served", "pending", "unavailable", "unenrolled"][index % 4],
));
let denyAlpha = false;
let holdAlpha = false;
let pendingAlpha;
const server = createServer(async (req, res) => {
  const url = new URL(req.url, "http://127.0.0.1");
  const asset = types.get(url.pathname);
  if (asset) {
    const [name, type] = asset;
    res.writeHead(200, { "Content-Type": type });
    res.end(await readFile(new URL("../web/" + name, import.meta.url)));
    return;
  }
  if (url.pathname === "/favicon.ico") {
    res.writeHead(204).end();
    return;
  }
  if (url.pathname.startsWith("/v1/organizations/alpha/machines/node/policy/")) {
    res.setHeader("Content-Type", "application/json");
    if (url.pathname.endsWith("/history")) {
      const before = url.searchParams.get("before");
      const entries = before ? [1] : [latestPolicy, 2];
      res.end(JSON.stringify({ organization_id: "alpha", machine_id: "node", current_revision: latestPolicy,
        revisions: entries.map((revision) => ({ revision, license_revision: 7, issued_at: start,
          expires_at: start + 120, installed_at: start, rule_count: 2, restriction_count: 0,
          restored_from: revision === 4 ? 1 : null })),
        next_before: before ? null : 2 }));
    } else {
      const chunks = [];
      for await (const chunk of req) chunks.push(chunk);
      const body = Buffer.concat(chunks).toString("utf8");
      const fields = JSON.parse(body);
      const preview = url.pathname.endsWith("/preview");
      restores.push({ preview, body });
      if (restoreStatus !== 200) {
        res.writeHead(restoreStatus).end(JSON.stringify({ detail: rawPolicy }));
      } else {
        if (!preview) latestPolicy = 4;
        res.end(JSON.stringify({ organization_id: "alpha", machine_id: "node",
          source_revision: fields.source_revision, revision: 4, preview, changed: true }));
      }
    }
    return;
  }
  const group = /^\/v1\/organizations\/(alpha|beta)\/machine-groups\/([a-z-]+)$/.exec(url.pathname);
  if (group) {
    const [, org, name] = group;
    if (req.headers.authorization !== "Bearer " + (org === "alpha" ? alphaToken : betaToken)) {
      unauthorized.push(org);
      res.writeHead(403).end();
      return;
    }
    res.setHeader("Content-Type", "application/json");
    if (req.method === "PUT") {
      const chunks = [];
      for await (const chunk of req) chunks.push(chunk);
      const body = JSON.parse(Buffer.concat(chunks));
      groupWrites.push(body);
      if (body.expected_revision !== (savedGroup?.revision ?? 0)) {
        res.writeHead(409).end(JSON.stringify({ code: "machine_group_changed" }));
        return;
      }
      savedGroup = { organization_id: org, group_id: name, revision: body.expected_revision + 1,
        license_revision: body.license_revision, machine_ids: body.machine_ids, current: true };
    }
    const snapshot = savedGroup?.group_id === name ? savedGroup : null;
    if (req.method === "GET" && delayGroup) await new Promise((resolve) => { heldGroup = resolve; });
    if (!snapshot) res.writeHead(404).end(JSON.stringify({ code: "machine_group_not_found" }));
    else res.end(JSON.stringify(snapshot));
    return;
  }
  const rollout = /^\/v1\/organizations\/(alpha|beta)(?:\/machine-groups\/([a-z-]+))?\/policy-rollouts(\/preview)?$/.exec(url.pathname);
  if (rollout && req.method === "POST") {
    const [, org, groupId, previewPath] = rollout;
    if (req.headers.authorization !== "Bearer " + (org === "alpha" ? alphaToken : betaToken)) {
      unauthorized.push(org);
      res.writeHead(401).end();
      return;
    }
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const body = Buffer.concat(chunks).toString("utf8");
    const { policies, license_revision, group_revision } = JSON.parse(body);
    const preview = Boolean(previewPath);
    batches.push({ org, groupId, preview, body });
    if (preview && holdPreview) await new Promise((resolve) => { pendingPreview = resolve; });
    res.setHeader("Content-Type", "application/json");
    if (groupId && (!savedGroup || groupId !== savedGroup.group_id || group_revision !== savedGroup.revision)) {
      res.writeHead(409).end(JSON.stringify({ code: "machine_group_changed" }));
      return;
    }
    if (rolloutOutcome !== 200) {
      res.writeHead(rolloutOutcome).end(JSON.stringify({ detail: rawPolicy }));
      return;
    }
    res.end(JSON.stringify({
      organization_id: org, preview, license_revision,
      machines: policies.map(({ machine_id }) => ({ machine_id, revision: 9, changed: true })),
    }));
    return;
  }
  if (url.pathname === "/v1/organizations/alpha/license" && req.method === "PUT"
      && req.headers.authorization === "Bearer " + alphaToken) {
    for await (const unused of req) void unused;
    res.writeHead(204).end();
    return;
  }
  const match = /^\/v1\/organizations\/(alpha|beta)\/machines(\/node\/license)?$/.exec(url.pathname);
  if (!match) {
    res.writeHead(404).end();
    return;
  }
  const [, org, license] = match;
  if (req.headers.authorization !== "Bearer " + (org === "alpha" ? alphaToken : betaToken)
      || req.headers.cookie) {
    unauthorized.push(org);
    res.writeHead(401).end();
    return;
  }
  res.setHeader("Content-Type", "application/json");
  if (license) {
    res.end(JSON.stringify({ edition: "enterprise", reason: "active", expires_at: start, revision: 7 }));
    return;
  }
  const after = url.searchParams.get("after");
  calls.push({ org, after, limit: url.searchParams.get("limit") });
  if (org === "alpha" && holdAlpha) {
    await new Promise((resolve) => { pendingAlpha = resolve; });
  }
  if (org === "alpha" && denyAlpha) {
    res.writeHead(403).end(JSON.stringify({ detail: alphaToken }));
    return;
  }
  const nextPage = org === "alpha" && after === null;
  res.end(JSON.stringify({
    organization_id: org, license_revision: org === "alpha" ? 7 : null,
    expires_at: org === "alpha" ? start : null,
    max_machines: org === "alpha" ? 40 : null, assigned: org === "alpha" ? 26 : 1,
    enrolled: org === "alpha" ? 23 : 0,
    machines: nextPage ? first : org === "alpha" ? [machine("Alpha-26", "served")] : [machine("Beta-01", "unenrolled")],
    next_after: nextPage ? "Alpha-25" : null,
  }));
});

let browser;
try {
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const origin = "http://127.0.0.1:" + server.address().port;
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const page = await browser.newPage({ viewport: { width: 1200, height: 850 } });
  page.setDefaultTimeout(5_000);
  const exceptions = [];
  page.on("pageerror", (error) => exceptions.push(error.name));
  await page.goto(origin + "/console");
  const fleet = page.getByRole("region", { name: "Machine inventory" });
  const refresh = fleet.getByRole("button", { name: "Refresh fleet" });
  const next = fleet.getByRole("button", { name: "Next page" });
  const firstPage = fleet.getByRole("button", { name: "First page" });
  const rows = fleet.getByRole("list", { name: "Machines" }).getByRole("listitem");
  const scope = page.locator("#scope");

  async function connect(org, token) {
    await scope.getByLabel("Organization").fill(org);
    await scope.getByLabel("Machine").fill("node");
    await scope.getByLabel("Management token").fill(token);
    await scope.getByRole("button", { name: "Connect" }).click();
  }

  const ready = (count) => fleet.getByRole("status").getByText(count, { exact: true }).waitFor();
  assert.ok(await refresh.isDisabled());
  await connect("alpha", alphaToken);
  await ready("Showing 25 machines for alpha.");
  assert.equal(await rows.count(), 25);
  assert.match(await fleet.locator("#fleet-help").innerText(), /does not confirm.*applied.*online/);
  assert.equal(await fleet.locator("#fleet-revision").innerText(), "7");
  assert.equal(await fleet.locator("#fleet-capacity").innerText(), "40");
  assert.equal(await fleet.locator("#fleet-assigned").innerText(), "26");
  assert.equal(await fleet.locator("#fleet-enrolled").innerText(), "23");
  assert.match(await fleet.locator("#fleet-expiration").innerText(), /T08:00:00Z$/);
  for (const [name, state] of [["Alpha-01", "Served"], ["Alpha-02", "Awaiting fetch"],
                               ["Alpha-03", "No current lease"], ["Alpha-04", "Not enrolled"]]) {
    await rows.filter({ hasText: name }).getByText(state, { exact: true }).waitFor();
  }
  assert.equal(await rows.filter({ hasText: "Alpha-04" }).locator("dd").first().innerText(), "-");
  assert.ok(await firstPage.isDisabled());
  await next.evaluate((button) => { button.click(); button.click(); });
  await ready("Showing 1 machine for alpha.");
  assert.equal(await rows.count(), 1);
  await rows.getByText("Alpha-26", { exact: true }).waitFor();
  assert.ok(await next.isDisabled());
  assert.deepEqual(calls.map(({ after, limit }) => [after, limit]), [[null, "25"], ["Alpha-25", "25"]]);
  await firstPage.click();
  await ready("Showing 25 machines for alpha.");

  const rollout = page.getByRole("region", { name: "Roll out signed policies" });
  const upload = rollout.getByLabel("Policy batch");
  const preview = rollout.getByRole("button", { name: "Preview batch" });
  const publish = rollout.getByRole("button", { name: "Publish batch" });
  const rolloutStatus = (expected) => rollout.getByRole("status").getByText(expected).waitFor();
  async function select(body) {
    await upload.setInputFiles({ name: "fixture.json", mimeType: "application/json", buffer: Buffer.from(body) });
  }
  assert.ok(await publish.isDisabled());
  await select("x".repeat(2 * 1024 * 1024 + 1));
  await preview.click();
  await rolloutStatus("Choose a nonempty JSON policy batch no larger than 2 MiB.");
  assert.equal(batches.length, 0);
  await select(batch("Alpha-02"));
  await preview.click();
  await rolloutStatus("Review the preview, then choose Publish batch when ready.");
  assert.deepEqual(batches.map((entry) => entry.preview), [true]);
  await rollout.getByText("Policy revision 9", { exact: true }).waitFor();

  await select(batch("Alpha-03"));
  assert.ok(await publish.isDisabled());
  assert.ok(await rollout.locator("#rollout-review").isHidden());
  await preview.click();
  await rolloutStatus("Review the preview, then choose Publish batch when ready.");
  const install = page.locator("#install");
  await install.getByLabel("Signed document").setInputFiles({
    name: "license.json", mimeType: "application/json", buffer: Buffer.from("{}"),
  });
  await install.getByRole("button", { name: "Install document" }).click();
  await page.locator("#notice").getByText("Signed document installed.", { exact: true }).waitFor();
  assert.ok(await publish.isDisabled());

  await preview.click();
  await rolloutStatus("Review the preview, then choose Publish batch when ready.");
  rolloutOutcome = 503;
  await publish.click();
  await rolloutStatus("Could not confirm publication. Refresh the fleet and preview the batch again before retrying.");
  assert.ok(await publish.isDisabled());
  assert.equal(batches.filter((entry) => !entry.preview).length, 1);
  assert.equal(batches.at(-1).body, batch("Alpha-03"));

  rolloutOutcome = 403;
  await preview.click();
  await rolloutStatus("You do not have access to preview policy rollouts.");
  assert.ok(await publish.isDisabled());
  rolloutOutcome = 200;
  await preview.click();
  await rolloutStatus("Review the preview, then choose Publish batch when ready.");
  const reload = page.waitForRequest((req) => req.url() === origin + "/v1/organizations/alpha/machines?limit=25");
  await publish.evaluate((button) => { button.click(); button.click(); });
  await reload;
  await rolloutStatus("Policy batch published.");
  assert.ok(await publish.isDisabled());
  assert.equal(batches.filter((entry) => !entry.preview).length, 2);
  assert.equal(batches.at(-1).body, batches.at(-2).body);
  await ready("Showing 25 machines for alpha.");
  assert.ok(!(await rollout.innerText()).includes(rawPolicy));

  holdPreview = true;
  const requested = page.waitForRequest((req) => req.url().endsWith("/policy-rollouts/preview"));
  await preview.click();
  await requested;
  await select(batch("Alpha-04"));
  assert.ok(await publish.isDisabled());
  await rolloutStatus("Preview the selected batch before publishing.");
  assert.ok(pendingPreview, "preview did not reach the fixture");
  pendingPreview();
  holdPreview = false;

  const history = page.getByRole("region", { name: "Machine policy history" });
  const historyStatus = history.locator("#history-note");
  const restoreNote = history.locator("#restore-note");
  const latestHistory = history.getByRole("button", { name: "Load latest revisions" });
  const olderHistory = history.getByRole("button", { name: "Load older revisions" });
  const restorePreview = history.getByRole("button", { name: "Preview restore" });
  const installRestore = history.getByRole("button", { name: "Install restored policy" });
  const restoreFile = history.getByLabel("Signed restore file");
  function selectRestore(source_revision) {
    return restoreFile.setInputFiles({ name: "restore.json", mimeType: "application/json",
      buffer: Buffer.from(JSON.stringify({ expected_revision: 3, source_revision, signed: rawPolicy })) });
  }
  await historyStatus.getByText("Current revision: 3.").waitFor();
  await history.getByRole("button", { name: "Select revision 2" }).click();
  await selectRestore(2);
  await restorePreview.click();
  await restoreNote.getByText("Preview: restore revision 2 as revision 4.").waitFor();
  assert.deepEqual(restores.map(({ preview }) => preview), [true]);
  await olderHistory.click();
  await history.getByRole("button", { name: "Select revision 1" }).waitFor();
  assert.ok(await installRestore.isDisabled());
  await history.getByRole("button", { name: "Select revision 1" }).click();
  await selectRestore(1);
  restoreStatus = 422;
  await restorePreview.click();
  await restoreNote.getByText("The signed restore is expired or invalid.").waitFor();
  restoreStatus = 200;
  await restorePreview.click();
  await restoreNote.getByText("Preview: restore revision 1 as revision 4.").waitFor();
  restoreStatus = 409;
  await installRestore.click();
  await restoreNote.getByText("The current policy changed.").waitFor();
  assert.ok(await installRestore.isDisabled());
  restoreStatus = 200;
  await latestHistory.click();
  await olderHistory.click();
  await history.getByRole("button", { name: "Select revision 1" }).click();
  await restorePreview.click();
  await restoreNote.getByText("Preview: restore revision 1 as revision 4.").waitFor();
  await installRestore.click();
  await restoreNote.getByText("Restored policy installed as revision 4.").waitFor();
  await history.getByText("Restored from revision 1").waitFor();
  assert.equal(restores.at(-1).body, restores.at(-2).body);
  assert.ok(!(await history.innerText()).includes(rawPolicy));

  const groups = page.getByRole("region", { name: "Manage machine groups" });
  const groupName = groups.getByLabel("Group ID");
  const groupMembers = groups.getByLabel("Enrolled machine IDs");
  const groupRevision = groups.getByLabel("Group license revision");
  const loadGroup = groups.getByRole("button", { name: "Load group" });
  const saveGroup = groups.getByRole("button", { name: "Save group" });
  const groupStatus = (expected) => groups.getByRole("status").getByText(expected).waitFor();
  await rollout.getByLabel("Rollout target").selectOption("group");
  assert.ok(await preview.isDisabled());
  await groupName.fill("canary");
  await loadGroup.click();
  await groupStatus("Group not found. Save to create it.");
  await groupRevision.fill("7");
  await groupMembers.fill("Alpha-01, Alpha-01");
  await saveGroup.click();
  await groupStatus("Enter a valid license revision and up to 100 distinct enrolled machine IDs.");
  assert.equal(groupWrites.length, 0);
  await groupMembers.fill("Alpha-01");
  await saveGroup.click();
  await groupStatus("Group canary / revision 1 / 1 machine.");
  assert.deepEqual(groupWrites.at(-1), { expected_revision: 0, license_revision: 7, machine_ids: ["Alpha-01"] });

  const beforeInvalidGroup = batches.length;
  await select(batch("Alpha-02"));
  await preview.click();
  await rolloutStatus("The batch must match the loaded group membership and license revision.");
  assert.equal(batches.length, beforeInvalidGroup);
  await select(batch("Alpha-01"));
  await preview.click();
  await rolloutStatus("Review the preview, then choose Publish batch when ready.");
  assert.equal(batches.at(-1).groupId, "canary");
  assert.equal(JSON.parse(batches.at(-1).body).group_revision, 1);
  await groupMembers.fill("");
  assert.ok(await publish.isDisabled());
  assert.ok(await preview.isDisabled());
  await saveGroup.click();
  await groupStatus("This group is disabled.");
  assert.deepEqual(groupWrites.at(-1), { expected_revision: 1, license_revision: 7, machine_ids: [] });
  assert.ok(await preview.isDisabled());

  await groupMembers.fill("Alpha-01");
  await saveGroup.click();
  await groupStatus("Group canary / revision 3 / 1 machine.");
  await preview.click();
  await rolloutStatus("Review the preview, then choose Publish batch when ready.");
  savedGroup = { ...savedGroup, revision: 4 };
  await publish.click();
  await rolloutStatus("Could not confirm publication.");
  assert.ok(await publish.isDisabled());
  assert.ok(await preview.isDisabled());
  await loadGroup.click();
  await groupStatus("Group canary / revision 4 / 1 machine.");
  await preview.click();
  await rolloutStatus("Review the preview, then choose Publish batch when ready.");
  await publish.click();
  await rolloutStatus("Policy batch published.");
  assert.equal(batches.at(-1).groupId, "canary");
  assert.equal(batches.at(-1).body, batches.at(-2).body);
  assert.equal(JSON.parse(batches.at(-1).body).group_revision, 4);
  assert.ok(!(await rollout.innerText()).includes(rawPolicy));

  delayGroup = true;
  const groupFetch = page.waitForRequest((req) => req.url().endsWith("/machine-groups/canary"));
  await loadGroup.click();
  await groupFetch;
  await groupName.fill("other");
  if (!heldGroup) await groupStatus("Load the selected group.");
  assert.ok(heldGroup, "lookup did not reach the fixture");
  heldGroup();
  delayGroup = false;
  assert.ok(await preview.isDisabled());

  denyAlpha = true;
  await refresh.click();
  await ready("Could not load the fleet inventory. Check your management access and refresh to try again.");
  assert.equal(await rows.count(), 0);
  assert.ok(await fleet.locator("#fleet-summary").isHidden());
  assert.ok(await fleet.getByRole("navigation", { name: "Fleet pages" }).isHidden());
  denyAlpha = false;

  holdAlpha = true;
  const delayed = page.waitForRequest((req) => req.url() === origin + "/v1/organizations/alpha/machines?limit=25");
  await refresh.click();
  await delayed;
  await ready("Loading fleet inventory...");
  assert.ok(await refresh.isDisabled());
  await connect("beta", betaToken);
  await ready("Showing 1 machine for beta.");
  await rows.getByText("Beta-01", { exact: true }).waitFor();
  assert.ok(pendingAlpha, "the fixture did not receive the delayed request");
  pendingAlpha();
  assert.equal(await rows.count(), 1);
  assert.ok(await publish.isDisabled());
  assert.equal(await upload.inputValue(), "");
  assert.equal(await rows.getByText("Alpha-01", { exact: true }).count(), 0);
  assert.equal(await fleet.locator("#fleet-revision").innerText(), "-");
  assert.equal(await scope.getByLabel("Management token").inputValue(), "");
  assert.deepEqual(await page.evaluate(() => [localStorage.length, sessionStorage.length]), [0, 0]);
  assert.deepEqual(await page.context().cookies(), []);
  assert.ok(!(await page.locator("body").innerText()).includes(alphaToken));
  assert.ok(!(await page.locator("body").innerText()).includes(betaToken));

  await page.setViewportSize({ width: 390, height: 720 });
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
  await refresh.focus();
  await page.keyboard.press("Enter");
  await ready("Showing 1 machine for beta.");
  assert.deepEqual(calls.at(-1), { org: "beta", after: null, limit: "25" });
  assert.deepEqual(unauthorized, [], "credential crossed its organization boundary");
  assert.deepEqual(exceptions, []);
  console.log("PASS fleet console: inventory, responsive layout, pagination, scope changes, rollout review and publication");
} finally {
  pendingAlpha?.();
  pendingPreview?.();
  heldGroup?.();
  await browser?.close();
  await new Promise((resolve) => server.close(resolve));
}
