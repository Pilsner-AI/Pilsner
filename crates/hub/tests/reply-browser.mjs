import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createHmac, randomUUID } from "node:crypto";
import { createServer } from "node:http";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { createRequire } from "node:module";
import { DatabaseSync } from "node:sqlite";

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
const outcomes = new Map();
const outcomeAttempts = new Map();
const provider = createServer(async (request, response) => {
  let data = "";
  for await (const chunk of request) data += chunk;
  const id = request.headers["idempotency-key"];
  assert.ok(id);
  assert.equal(request.headers.authorization, "Bearer " + outbound);
  if (request.url === "/outcome") {
    const body = JSON.parse(data);
    assert.deepEqual(Object.keys(body).sort(), ["event", "run_id", "status", "version"]);
    if (body.event === "workflow.dispatch.terminal") {
      assert.equal(id, body.run_id);
      return response.writeHead(204).end();
    }
    if (body.event === "workflow.run.notice") {
      assert.ok(["budget_exhausted", "evaluator_blocked"].includes(body.status));
    } else {
      assert.equal(body.event, "workflow.run.terminal");
      assert.equal(body.status, "completed");
    }
    assert.notEqual(id, body.run_id);
    if (outcomes.has(id)) assert.deepEqual(outcomes.get(id), body);
    outcomes.set(id, body);
    const attempt = (outcomeAttempts.get(id) ?? 0) + 1;
    outcomeAttempts.set(id, attempt);
    return response.writeHead(attempt === 1 ? 502 : 204).end();
  }
  assert.match(request.url, /^\/repos\/synthetic\/private-target\/issues\/1[78]\/comments$/);
  assert.match(JSON.parse(data).body, /Reference:/);
  assert.ok(!data.includes(privateBody));
  const count = (counts.get(id) ?? 0) + 1;
  counts.set(id, count);
  response.writeHead(request.url.includes("/18/") ? 400 : count === 1 ? 500 : 201).end();
});
provider.listen(0, "127.0.0.1");
await once(provider, "listening");
const config = join(dir, "replies.json");
const database = join(dir, "hub.sqlite");
const receiver = "http://127.0.0.1:" + provider.address().port;
await writeFile(config, JSON.stringify([{
  org: "fixture", connection: "github", service: "github",
  endpoint: receiver, token_env: "FIXTURE_OUTBOUND_KEY",
}, {
  org: "fixture", connection: "probe", service: "notification",
  endpoint: receiver + "/outcome", token_env: "FIXTURE_OUTBOUND_KEY",
}]), { mode: 0o600 });
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("PILSNER_HUB_")));
const hub = spawn(binary, ["--database", database, "--bind", "127.0.0.1:0", "--reply-config", config], {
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
  await setup(prefix + "/triggers/manual", "name: manual\non: {manual.run: {}}\nrun:\n  target: {workspace: fixture}\n  agent: {provider: fixture}\n  prompt: Private fixture\n", admin, "PUT");
  const details = (id) => prefix + "/activity/runs/" + id;
  const wait = async check => {
    for (let i = 0; i < 100; i++) {
      if (await check()) return;
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    throw new Error("Hub reply state did not settle");
  };
  async function createReply(delivery, replyState = "uncertain") {
    const raw = JSON.stringify({ action: "opened", sender: { login: "alice" },
      repository: { full_name: "synthetic/private-target" }, issue: { title: "fixture " + delivery, number: replyState === "failed" ? 18 : 17, body: privateBody } });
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
    await wait(async () => (await setup(details(job.run_id), undefined, reader, "GET")).reply_state === replyState);
    return job.run_id;
  }
  async function createManual(status) {
    const receipt = await setup(prefix + "/triggers/manual/dispatch", { delivery_key: status, prompt: privateBody });
    if (status !== "queued") {
      const { job } = await setup("/v1/workers/" + worker.id + "/claim", {}, worker.token);
      assert.equal(job.run_id, receipt.run_ids[0]);
      await setup("/v1/workers/" + worker.id + "/runs/" + job.run_id,
        { lease_token: job.lease_token, status, output: { error: privateBody } }, worker.token);
    }
    return receipt.run_ids[0];
  }
  const retry = await createReply("retry");
  const mark = await createReply("mark");
  const failedReply = await createReply("reply-failed", "failed");
  const failedRun = await createManual("failed");
  const succeeded = await createManual("succeeded");
  const queued = await createManual("queued");
  const activity = prefix + "/activity";
  const attention = activity + "?view=runs&needs_attention=true";
  const readActivity = query => setup(query, undefined, reader, "GET");
  let next = attention + "&limit=1";
  const paged = [];
  while (next) {
    assert.ok(paged.length < 4, "unexpected attention cursor");
    const page = await readActivity(next);
    assert.equal(page.runs.length, 1);
    assert.ok(!JSON.stringify(page).includes(privateBody));
    paged.push(page.runs[0].run_id);
    next = page.next_cursor ? attention + "&limit=1&cursor=" + encodeURIComponent(page.next_cursor) : null;
  }
  assert.deepEqual(paged.sort(), [retry, mark, failedReply, failedRun].sort());
  const ids = ({ runs }) => runs.map(row => row.run_id).sort();
  assert.deepEqual(ids(await readActivity(attention + "&status=succeeded&provider=github&worker=synthetic")),
    [retry, mark, failedReply].sort());
  assert.deepEqual(ids(await readActivity(attention + "&provider=manual&worker=synthetic")), [failedRun]);
  assert.deepEqual(ids(await readActivity(attention + "&worker=missing")), []);
  assert.equal((await api(attention, undefined, "", "GET")).status, 401);
  assert.equal((await api(activity + "?view=unmatched&needs_attention=true", undefined, reader, "GET")).status, 422);
  assert.equal((await api(activity + "?needs_attention=true", undefined, reader, "GET")).status, 422);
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
  const runRow = id => page.getByRole("row").filter({ has: page.getByRole("button", { name: new RegExp("Review run .* " + id + "$") }) });
  assert.equal(await runRow(queued).count(), 1);
  assert.equal(await runRow(succeeded).count(), 1);
  await page.getByLabel("Review filter").selectOption("true");
  await runRow(failedRun).getByText("failed", { exact: true }).waitFor();
  await runRow(failedReply).getByText("Failed", { exact: true }).waitFor();
  assert.equal(await runRow(queued).count(), 0);
  assert.equal(await runRow(succeeded).count(), 0);
  assert.match(new URL(page.url()).hash, /^#activity\?needs_attention=true$/);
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
  await runRow(retry).waitFor({ state: "detached" });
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
  await runRow(mark).waitFor({ state: "detached" });
  assert.equal(await page.getByRole("button", { name: "Mark delivered" }).isVisible(), false);
  assert.equal(counts.get(mark), 1);
  const clientState = await page.evaluate(() =>
    JSON.stringify({ href: location.href, state: history.state, local: { ...localStorage }, session: { ...sessionStorage } }));
  assert.ok(!leaked.some(secret => clientState.includes(secret)), "secret in browser storage or navigation");
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  console.log("PASS: Hub filters and pages work and reply failures; Chromium reconciles uncertain replies through scoped Hub HTTP");

  const schedule = "sch_" + randomUUID().replaceAll("-", "");
  const target = { worker:worker.id, schedule_id:schedule, experiment_id:"fixture",
    target_host_id:server };
  const outcomeTrigger = prefix + "/triggers/research";
  await setup(outcomeTrigger, {
    name:"research", on:{"manual.run":{}},
    run:{target:{workspace:"fixture"}, experiment_schedule:target, notify:"probe",
      notify_events:["budget_exhausted", "evaluator_blocked"]},
  }, admin, "PUT");
  const workerPath = "/v1/workers/" + worker.id;
  async function createOutcome(delivery_key, notices = []) {
    const receipt = await setup(outcomeTrigger + "/dispatch", {
      delivery_key, reviewed_research:{revision:1, workspace:"fixture", target},
    });
    const response = await api(workerPath + "/claim-experiment", {}, worker.token, "POST",
      {"X-Pilsner-Experiment-Schedules":schedule});
    assert.equal(response.status, 200);
    const {job} = await response.json();
    assert.equal(job.run_id, receipt.run_ids[0]);
    const endpoint = workerPath + "/runs/" + job.run_id;
    const local = "exprun_schedule_" + "d".repeat(64);
    await setup(endpoint, {lease_token:job.lease_token,status:"succeeded",output:{experimentRunId:local}}, worker.token);
    await setup(endpoint + "/outcome", {local_run_id:local,outcome:"completed"}, worker.token);
    for (const notice of notices) {
      await setup(endpoint + "/notice", {local_run_id:local,notice}, worker.token);
    }
    await wait(async () => {
      const run = await setup(details(job.run_id), undefined, reader, "GET");
      return run.reply_state === "sent" && run.workflow_outcome.delivery === "uncertain" &&
        (!notices.length || run.workflow_notices?.length === notices.length &&
          run.workflow_notices.every(row => row.delivery === "uncertain"));
    });
    const run = await setup(details(job.run_id), undefined, reader, "GET");
    return {run:job.run_id, id:run.workflow_outcome.delivery_id, notices:run.workflow_notices};
  }
  const retryOutcome = await createOutcome("outcome-retry");
  const markOutcome = await createOutcome("outcome-mark");
  const outcomeRoute = id => details(id) + "/outcome-reconciliation";
  const confirm = page.getByRole("button", {name:"Confirm outcome action", exact:true});
  const retryButton = page.getByRole("button", {name:"Retry outcome notification", exact:true});
  const markButton = page.getByRole("button", {name:"Mark outcome delivered", exact:true});
  const reviewOutcome = id => runRow(id).getByRole("button", {name:"Review run research " + id}).click();
  await page.getByRole("button", {name:"Close", exact:true}).click();
  await open(reader);
  await page.getByLabel("Review filter").selectOption("true");
  await reviewOutcome(retryOutcome.run);
  await page.locator("#run-detail").getByText(retryOutcome.id, {exact:true}).waitFor();
  assert.equal(await retryButton.isVisible(), false);
  assert.equal((await api(outcomeRoute(retryOutcome.run),
    {action:"retry", expected_attempts:1, delivery_id:retryOutcome.id}, reader)).status, 403);
  await open(operator);
  await reviewOutcome(retryOutcome.run);
  await retryButton.click();
  await page.getByText("the receiver could process it twice", {exact:false}).waitFor();
  await page.getByRole("button", {name:"Cancel outcome action", exact:true}).click();
  assert.equal(outcomeAttempts.get(retryOutcome.id), 1);
  await retryButton.click();
  await confirm.click();
  await page.getByText("Another outcome delivery attempt was queued.", {exact:true}).waitFor();
  await runRow(retryOutcome.run).waitFor({state:"detached"});
  await wait(async () => (await setup(details(retryOutcome.run), undefined, operator, "GET")).workflow_outcome.delivery === "sent");
  assert.equal(outcomeAttempts.get(retryOutcome.id), 2);
  await page.getByRole("button", {name:"Close", exact:true}).click();
  await reviewOutcome(markOutcome.run);
  await markButton.click();
  await confirm.click();
  await page.getByText("Outcome notification recorded as delivered.", {exact:true}).waitFor();
  await runRow(markOutcome.run).waitFor({state:"detached"});
  assert.equal(outcomeAttempts.get(markOutcome.id), 1);
  assert.equal((await setup(details(markOutcome.run), undefined, operator, "GET")).reply_state, "sent");
  const db = new DatabaseSync(database, {readOnly:true});
  try {
    const audit = db.prepare("SELECT action,subject FROM audit WHERE action LIKE 'outcome_notification_reconciled_%' ORDER BY sequence").all();
    assert.deepEqual(audit.map(row => [row.action,row.subject]), [
      ["outcome_notification_reconciled_retry", retryOutcome.run + ":" + retryOutcome.id + ":1"],
      ["outcome_notification_reconciled_delivered", markOutcome.run + ":" + markOutcome.id + ":1"],
    ]);
  } finally {
    db.close();
  }
  console.log("PASS: Activity reconciles the exact outcome delivery separately from dispatch and audits both decisions");

  const mixed = await createOutcome("notice-recovery", ["budget_exhausted", "evaluator_blocked"]);
  const [budget, evaluator] = mixed.notices;
  assert.equal(budget.kind, "budget_exhausted");
  assert.equal(evaluator.kind, "evaluator_blocked");
  assert.equal(new Set([mixed.id, budget.delivery_id, evaluator.delivery_id]).size, 3);
  const noticeRetry = page.getByRole("button", {name:"Retry notice: Budget exhausted", exact:true});
  const noticeMark = page.getByRole("button", {name:"Mark notice delivered: Evaluator blocked", exact:true});
  const noticeConfirm = page.getByRole("button", {name:"Confirm notice action", exact:true});
  const noticeRoute = details(mixed.run) + "/notice-reconciliation";
  const retryBudget = {action:"retry", kind:budget.kind, delivery_id:budget.delivery_id, expected_attempts:1};
  await open(reader);
  await reviewOutcome(mixed.run);
  await page.locator("#run-detail").getByText(budget.delivery_id, {exact:true}).waitFor();
  assert.equal(await noticeRetry.count(), 0);
  assert.equal((await api(noticeRoute, retryBudget, reader)).status, 403);
  await open(operator);
  await reviewOutcome(mixed.run);
  await noticeRetry.click();
  const confirmText = page.locator("#notice-confirm-description");
  assert.ok(await page.locator("#run-detail").evaluate(element => element.scrollWidth <= element.clientWidth + 1));
  assert.match(await confirmText.innerText(), /Budget exhausted.*Attempt 1.*twice/);
  assert.ok((await confirmText.innerText()).includes(budget.delivery_id));
  await page.getByRole("button", {name:"Cancel notice action", exact:true}).click();
  assert.ok(await noticeRetry.evaluate(button => document.activeElement === button));
  assert.equal(outcomeAttempts.get(budget.delivery_id), 1);
  await noticeRetry.click();
  await markButton.click();
  assert.equal(await noticeConfirm.isVisible(), false);
  await noticeMark.click();
  assert.equal(await confirm.isVisible(), false);
  assert.ok((await confirmText.innerText()).includes(evaluator.delivery_id));
  await noticeConfirm.click();
  await page.getByText("Evaluator blocked: recorded as delivered.", {exact:true}).waitFor();
  assert.equal(await noticeMark.count(), 0);
  await noticeRetry.click();
  await noticeConfirm.click();
  await page.getByText("Budget exhausted: retry queued.", {exact:true}).waitFor();
  await wait(async () => (await setup(details(mixed.run), undefined, reader, "GET"))
    .workflow_notices.every(n => n.delivery === "sent"));
  const resolved = await setup(details(mixed.run), undefined, reader, "GET");
  assert.equal(resolved.reply_state, "sent");
  assert.equal(resolved.workflow_outcome.delivery, "uncertain");
  assert.equal(outcomeAttempts.get(mixed.id), 1);
  assert.equal(outcomeAttempts.get(budget.delivery_id), 2);
  assert.equal(outcomeAttempts.get(evaluator.delivery_id), 1);
  assert.equal((await api(noticeRoute, retryBudget, operator)).status, 409);
  const noticeDb = new DatabaseSync(database, {readOnly:true});
  try {
    const decisions = noticeDb.prepare("SELECT action,subject FROM audit WHERE action LIKE 'workflow_notice_reconciled_%' ORDER BY sequence").all();
    assert.deepEqual(decisions.map(row => [row.action,row.subject]), [
      ["workflow_notice_reconciled_delivered", mixed.run + ":" + evaluator.delivery_id + ":evaluator_blocked:1"],
      ["workflow_notice_reconciled_retry", mixed.run + ":" + budget.delivery_id + ":budget_exhausted:1"],
    ]);
  } finally {
    noticeDb.close();
  }
  console.log("PASS: two independent notice receipts, reader refusal, cancel, retry, mark delivered and stale replay");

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
