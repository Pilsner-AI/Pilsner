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
  console.log("PASS fleet console: inventory, responsive layout, pagination, access error, and scope change");
} finally {
  pendingAlpha?.();
  await browser?.close();
  await new Promise((resolve) => server.close(resolve));
}
