import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createHmac } from "node:crypto";
import { createServer } from "node:http";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { createRequire } from "node:module";

const { chromium } = createRequire(import.meta.url)(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const [binary, executablePath] = process.argv.slice(2);
const dir = await mkdtemp(join(tmpdir(), "hub-reconcile-"));
const admin = "fixture-hub-reconciliation-admin";
const github = "fixture-hub-reconciliation-signing-key";
const outbound = "fixture-hub-reconciliation-outbound-token";
const privateBody = "PRIVATE-SYNTHETIC-EVENT-BODY";
const agent = "agt_" + "a".repeat(32);
const server = "srv_" + "b".repeat(32);
const counts = new Map();
const provider = createServer(async (request, response) => {
  let data = "";
  for await (const chunk of request) data += chunk;
  const id = request.headers["idempotency-key"];
  assert.ok(id);
  assert.equal(request.headers.authorization, "Bearer " + outbound);
  assert.equal(request.url, "/repos/synthetic/private-target/issues/17/comments");
  assert.match(JSON.parse(data).body, /Reference:/);
  assert.ok(!data.includes(privateBody));
  const count = (counts.get(id) ?? 0) + 1;
  counts.set(id, count);
  response.writeHead(count === 1 ? 500 : 201).end();
});
provider.listen(0, "127.0.0.1");
await once(provider, "listening");
const config = join(dir, "replies.json");
await writeFile(config, JSON.stringify([{
  org: "fixture", connection: "github", service: "github",
  endpoint: "http://127.0.0.1:" + provider.address().port, token_env: "FIXTURE_OUTBOUND_KEY",
}]), { mode: 0o600 });
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("PILSNER_HUB_")));
const hub = spawn(binary, ["--database", join(dir, "hub.sqlite"), "--bind", "127.0.0.1:0", "--reply-config", config], {
  env: { ...env, PILSNER_HUB_BOOTSTRAP_TOKEN: admin, PILSNER_HUB_GITHUB_ORG: "fixture",
    PILSNER_HUB_GITHUB_SECRET: github, FIXTURE_OUTBOUND_KEY: outbound },
  stdio: ["ignore", "ignore", "pipe"],
});
const closed = once(hub, "close");
const lines = createInterface({ input: hub.stderr });
let browser;
try {
  const [line] = await Promise.race([
    once(lines, "line", { signal: AbortSignal.timeout(30_000) }),
    closed.then(() => { throw new Error("Hub exited before startup"); }),
  ]);
  const address = line.match(/^Pilsner Hub listening on (127\.0\.0\.1:\d+)$/)?.[1];
  assert.ok(address, "Hub must bind loopback");
  const base = "http://" + address;
  const prefix = "/v1/organizations/fixture";
  async function api(path, body, token = admin, method = "POST", headers = {}) {
    const response = await fetch(base + path, {
      method, headers: { authorization: "Bearer " + token, "content-type": "application/json", ...headers },
      body: body === undefined ? undefined : typeof body === "string" ? body : JSON.stringify(body),
    });
    return response;
  }
  async function setup(path, body, token, method) {
    const response = await api(path, body, token, method);
    assert.ok(response.ok, "fixture setup failed: " + response.status);
    return response.headers.get("content-type")?.includes("json") ? response.json() : null;
  }
  await setup("/v1/organizations", { id: "fixture", title: "Reconciliation fixture" });
  const reader = (await setup(prefix + "/keys", { scopes: ["activity"] })).token;
  const operator = (await setup(prefix + "/keys", { scopes: ["activity", "dispatch"] })).token;
  const trigger = "name: reply\non:\n  github.issue_created: { filters: { from_users: [alice] } }\nrun:\n  target: {workspace: fixture}\n  agent: {provider: fixture}\n  prompt: Private fixture\n  reply: true\n";
  const worker = await setup(prefix + "/workers", { name: "synthetic", workspaces: ["fixture"] });
  await setup("/v1/workers/" + worker.id + "/launch-catalog", [{
    workspace: "fixture", providers: [{ id: "fixture", modes: [], models: {}, default_model: null }],
  }], worker.token);
  await setup(prefix + "/triggers/reply", trigger, admin, "PUT");
  const details = (id) => prefix + "/activity/runs/" + id;
  const wait = async check => {
    for (let i = 0; i < 100; i++) {
      if (await check()) return;
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    throw new Error("Hub reply state did not settle");
  };
  async function createUncertain(delivery) {
    const raw = JSON.stringify({ action: "opened", sender: { login: "alice" },
      repository: { full_name: "synthetic/private-target" }, issue: { title: "fixture " + delivery, number: 17, body: privateBody } });
    const received = await fetch(base + "/integrations/github/events", { method: "POST", body: raw, headers: {
      "x-github-event": "issues", "x-github-delivery": delivery,
      "x-hub-signature-256": "sha256=" + createHmac("sha256", github).update(raw).digest("hex"),
    } });
    assert.ok(received.ok);
    const { job } = await setup("/v1/workers/" + worker.id + "/claim", {}, worker.token);
    const endpoint = "/v1/workers/" + worker.id + "/runs/" + job.run_id;
    if (delivery === "mark") {
      const body = { lease_token: job.lease_token, status: "running", agent_id: agent };
      assert.equal((await api(endpoint, body, worker.token, "POST", { "x-pilsner-session-server": server })).status, 204);
      assert.equal((await api(endpoint, body, worker.token, "POST", { "x-pilsner-session-server": "srv_" + "c".repeat(32) })).status, 409);
    }
    await setup(endpoint, {
      lease_token: job.lease_token, status: "succeeded",
      ...(delivery === "mark" ? { agent_id: agent, session_available: true } : {}),
    }, worker.token);
    await wait(async () => (await setup(details(job.run_id), undefined, reader, "GET")).reply_state === "uncertain");
    return job.run_id;
  }
  const retry = await createUncertain("retry");
  const mark = await createUncertain("mark");
  browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-crash-reporter"] });
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
  const leaked = [admin, reader, operator, outbound, privateBody, worker.token];
  page.on("request", request => {
    assert.ok(!leaked.some(secret => request.url().includes(secret)), "secret in request URL");
  });
  await page.goto(base);
  const access = page.getByLabel("Access key");
  async function open(token) {
    await page.getByLabel("Organization ID").fill("fixture");
    await access.fill(token);
    await page.getByRole("button", { name: "Open organization" }).click();
    await page.locator("#runs tr").first().waitFor();
  }
  async function review(id) {
    await page.getByRole("button", { name: "Review run reply " + id }).click();
    await page.locator("#run-detail").getByText("Delivery unconfirmed", { exact: true }).waitFor();
  }
  const route = id => details(id) + "/reply-reconciliation";
  await open(reader);
  await review(retry);
  assert.equal(await page.getByRole("button", { name: "Mark delivered" }).isVisible(), false);
  assert.equal((await api(route(retry), { action: "retry", expected_attempts: 1 }, reader)).status, 403);
  await open(operator);
  await review(retry);
  await page.getByRole("button", { name: "Queue another attempt" }).click();
  await page.getByRole("button", { name: "Cancel", exact: true }).click();
  assert.equal(counts.get(retry), 1);
  await page.getByRole("button", { name: "Queue another attempt" }).click();
  await page.getByText("A new attempt could post a duplicate.", { exact: false }).waitFor();
  await page.getByRole("button", { name: "Confirm", exact: true }).click();
  await page.getByText("Another delivery attempt was queued.").waitFor();
  await wait(async () => (await setup(details(retry), undefined, operator, "GET")).reply_state === "sent");
  assert.equal(counts.get(retry), 2);
  await page.getByRole("button", { name: "Close", exact: true }).click();

  await review(mark);
  await page.getByRole("button", { name: "Mark delivered" }).click();
  // Simulate a separate operator updating the same row before confirmation.
  assert.equal((await api(route(mark), { action: "delivered", expected_attempts: 1 }, operator)).status, 204);
  await page.getByRole("button", { name: "Confirm", exact: true }).click();
  await page.getByText("The reply changed. Reload the run and check its current status.").waitFor();
  await page.locator("#run-detail").getByText("Sent", { exact: true }).waitFor();
  assert.equal(await page.getByRole("button", { name: "Mark delivered" }).isVisible(), false);
  assert.equal(counts.get(mark), 1);
  const clientState = await page.evaluate(() =>
    JSON.stringify({ href: location.href, state: history.state, local: { ...localStorage }, session: { ...sessionStorage } }));
  assert.ok(!leaked.some(secret => clientState.includes(secret)), "secret in browser storage or navigation");
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  console.log("PASS: Chromium reconciles uncertain completion replies through scoped Hub HTTP");

  await page.goto("about:blank");
  await page.goto(base + "/#org=fixture&run=" + mark);
  await page.getByText("Enter an organization access key to review the linked run.").waitFor();
  assert.equal(await page.locator("#run-detail").isVisible(), false);
  await access.fill("invalid-key");
  await page.getByRole("button", { name: "Open organization" }).click();
  await page.waitForFunction(() => !document.getElementById("access-status").textContent.includes("linked run"));
  assert.equal(await page.locator("#run-detail").isVisible(), false);
  assert.equal((await api(details(mark), undefined, "", "GET")).status, 401);
  await open(reader);
  await page.locator("#run-detail").getByText(mark, { exact: true }).waitFor();
  const link = page.getByRole("link", { name: "Open agent in Pilsner" });
  assert.equal(await link.getAttribute("href"), "pilsner://h/" + server + "/agent/" + agent);
  await setup("/v1/organizations/fixture/workers/" + worker.id, undefined, admin, "DELETE");
  const revoked = await setup(details(mark), undefined, reader, "GET");
  assert.equal(revoked.session_url, undefined);
  console.log("PASS: authorized run review links to the verified agent and hides the link after worker revocation");
} finally {
  await browser?.close();
  hub.kill("SIGTERM");
  await closed;
  provider.close();
  await rm(dir, { recursive: true, force: true });
}
