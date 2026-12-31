import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

assert.equal(process.env.PILSNER_OFFLINE, "1", "Run in the offline Meshify slot");
const [binary, executablePath] = process.argv.slice(2);
assert.ok(binary, "Pass the local Hub binary and optionally a Chromium executable");
const { chromium } = createRequire(import.meta.url)(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const state = await mkdtemp(join(tmpdir(), "hub-swarm-trigger-"));
const admin = randomUUID();
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("PILSNER_HUB_")));
const hub = spawn(binary, ["--bind", "127.0.0.1:0", "--database", join(state, "hub.sqlite")], {
  env: { ...env, PILSNER_HUB_BOOTSTRAP_TOKEN: admin },
  stdio: ["ignore", "ignore", "pipe"],
});
const stopped = once(hub, "exit");
try {
  const lines = createInterface({input: hub.stderr});
  const [line] = await once(lines, "line", {signal: AbortSignal.timeout(20_000)});
  assert.match(line, /^Pilsner Hub listening on 127\.0\.0\.1:/);
  const origin = "http://" + line.split(" ").at(-1);
  const prefix = "/v1/organizations/demo";
  async function api(path, method = "GET", body, match) {
    const response = await fetch(origin + path, {
      method, headers: {authorization: "Bearer " + admin, "content-type": "application/json",
        ...(match === undefined ? {} : {"if-match": String(match)})},
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const raw = await response.text();
    assert.ok(response.ok, raw);
    return raw ? JSON.parse(raw) : null;
  }
  await api("/v1/organizations", "POST", {id:"demo", title:"Swarm fixture"});
  const worker = await api(prefix + "/workers", "POST", {name:"swarm-fixture", workspaces:["fixture"]});
  const browser = await chromium.launch({executablePath,args:["--no-sandbox","--disable-crash-reporter"]});
  try {
    for (const width of [390, 1440]) {
      const page = await browser.newPage({viewport:{width, height:900}});
      page.setDefaultTimeout(10_000);
      const errors = [], writes = [], rotations = [];
      page.on("pageerror", error => errors.push(error.message));
      page.on("request", request => {
        const path = new URL(request.url()).pathname;
        if (request.method() === "PUT" || (request.method() === "POST" && path.endsWith("/dispatch"))) {
          writes.push({path, match: request.headers()["if-match"], body: request.postDataJSON()});
        }
        if (request.method() === "POST" && path.endsWith("/webhook")) {
          rotations.push({path, match:request.headers()["if-match"], empty:request.postData() === null});
        }
      });
      try {
        const name = "swarm-schedule-" + width;
        const target = {
          hubOrigin: origin, workerId: worker.id, workspaceId: "fixture", scheduleId: "sch_" + "a".repeat(32),
          swarmId: "swarm_" + "b".repeat(32), targetHostId: "srv_" + "c".repeat(32),
          policyRevision: 7, definitionDigest: "d".repeat(64),
        };
        const expected = {
          worker: target.workerId, schedule_id: target.scheduleId, swarm_id: target.swarmId,
          target_host_id: target.targetHostId, policy_revision: 7, definition_digest: target.definitionDigest,
        };
        const btn = (name) => page.getByRole("button", {name, exact:true});
        const input = (name) => page.getByLabel(name, {exact:true});
        const status = (message) => page.getByText(message, {exact:false}).waitFor();
        await page.goto(origin);
        await input("Organization ID").fill("demo");
        await input("Access key").fill(admin);
        await btn("Open organization").click();
        await status("Organization open.");
        const editor = input("YAML");
        const draft = (await editor.inputValue()) + "\n# existing agent draft\n";
        await editor.fill(draft);
        await page.getByText("New Swarm trigger", {exact:true}).click();
        const paste = input("Saved Swarm Hub target");
        await paste.fill("pilsner-swarm-v1:" + JSON.stringify({...target, hubOrigin:"https://another.invalid"}));
        await btn("Fill Swarm target fields").click();
        await status("That Swarm schedule belongs to another Hub.");
        assert.equal(await input("Swarm workspace ID").inputValue(), "");
        await paste.fill("pilsner-swarm-v1:" + JSON.stringify(target));
        await btn("Fill Swarm target fields").click();
        await input("Swarm trigger name").fill(name);
        const recurring = input("Recurring Hub interval"), webhook = input("Authenticated webhook");
        const automatic = width === 1440;
        const notify = input("Swarm dispatch notification connection (optional)");
        const evaluator = page.locator("#swarm-trigger-notices").getByLabel("Evaluator blocked", {exact:true});
        if (automatic) {
          await notify.fill("workflow-receiver");
          await evaluator.check();
        }
        assert.equal(await recurring.isChecked(), false);
        assert.equal(await webhook.isChecked(), false);
        assert.equal(await input("Interval in seconds").isVisible(), false);
        if (automatic) {
          await recurring.check();
          for (const interval of ["59", "604801"]) {
            await input("Interval in seconds").fill(interval);
            await btn("Review Swarm trigger").click();
            await status("Enter a whole-number interval from 60 to 604800 seconds.");
            assert.equal(await btn("Publish Swarm trigger").isVisible(), false);
          }
          await input("Interval in seconds").fill("3600");
          await webhook.check();
        }
        await input("Swarm definition digest").fill("not-a-digest");
        await btn("Review Swarm trigger").click();
        await status("Enter the exact 64-character lowercase hex definition digest.");
        assert.equal(await btn("Publish Swarm trigger").isVisible(), false);
        await input("Swarm definition digest").fill(target.definitionDigest);
        await btn("Review Swarm trigger").click();
        const heading = page.getByRole("heading", {name:"Review Swarm trigger", exact:true});
        await heading.waitFor();
        assert.equal(await heading.evaluate(element => element === document.activeElement), true);
        const facts = page.locator("#swarm-trigger-facts");
        for (const value of ["demo", name, "1 (new trigger)", "fixture", worker.id, target.scheduleId,
          target.swarmId, target.targetHostId, "7", target.definitionDigest]) {
          await facts.getByText(value, {exact:true}).waitFor();
        }
        await facts.getByText(automatic
          ? "Manual request; Recurring Hub interval: every 3600 seconds; Authenticated webhook"
          : "Manual request", {exact:true}).waitFor();
        if (automatic) {
          await facts.getByText("workflow-receiver", {exact:true}).waitFor();
          await facts.getByText("Evaluator blocked", {exact:true}).waitFor();
          await evaluator.uncheck();
          assert.equal(await btn("Publish Swarm trigger").isVisible(), false);
          await evaluator.check();
          await notify.fill("other-receiver");
          assert.equal(await btn("Publish Swarm trigger").isVisible(), false);
          await notify.fill("workflow-receiver");
          await webhook.uncheck();
          assert.equal(await btn("Publish Swarm trigger").isVisible(), false);
          await webhook.check();
          await btn("Review Swarm trigger").click();
          await heading.waitFor();
        }
        assert.equal(writes.length, 0);
        assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
        await input("Swarm policy revision").fill("8");
        assert.equal(await btn("Publish Swarm trigger").isVisible(), false);
        await input("Swarm policy revision").fill("7");
        await btn("Review Swarm trigger").click();
        await heading.waitFor();
        await btn("Publish Swarm trigger").click();
        await status("Swarm trigger published as revision 1.");
        const trigger = prefix + "/triggers/" + name;
        const sources = {"manual.run":{}, ...(automatic && {
          "schedule.tick": {every_seconds:3600}, "webhook.received": {},
        })};
        assert.deepEqual(writes, [{path:trigger, match:"0", body:{
          name, on:sources, run:{target:{workspace:"fixture"}, swarm_schedule:expected,
            ...(automatic && {notify:"workflow-receiver", notify_events:["evaluator_blocked"]})},
        }}]);
        assert.equal(await editor.inputValue(), draft);
        assert.equal(await input("Existing triggers").locator(`option[value="${name}"]`).count(), 0);
        await input("Existing Swarm triggers").selectOption(name);
        const rotation = btn("Review Swarm webhook key rotation");
        assert.equal(await rotation.isVisible(), automatic);
        if (automatic) {
          const saved = await api(trigger + "/schedule");
          assert.equal(saved.status, "scheduled");
          assert.ok(saved.occurrences.length > 0);
        }
        await btn("Review one Swarm request").click();
        const dispatchHeading = page.getByRole("heading", {name:"Queue one Swarm request?", exact:true});
        await dispatchHeading.waitFor();
        assert.equal(await dispatchHeading.evaluate(element => element === document.activeElement), true);
        await page.locator("#swarm-run-scope").getByText(target.definitionDigest, {exact:true}).waitFor();
        assert.equal(await page.locator("#swarm-run-scope").getByText("workflow-receiver", {exact:true}).count(), automatic ? 1 : 0);
        assert.equal(writes.length, 1);
        await btn("Cancel Swarm request").click();
        assert.equal(await btn("Queue Swarm request").isVisible(), false);
        assert.equal(writes.length, 1);

        await btn("Review one Swarm request").click();
        await dispatchHeading.waitFor();
        const next = structuredClone(writes[0].body);
        next.run.swarm_schedule.policy_revision = 8;
        await api(trigger, "PUT", next, 1);
        await btn("Queue Swarm request").click();
        await status("Swarm trigger changed. Refresh triggers and review it again.");
        assert.deepEqual(writes[1].body.reviewed_swarm, {revision:1, workspace:"fixture", target:expected});
        assert.equal(await btn("Queue Swarm request").isVisible(), false);
        await page.locator("#refresh-triggers").click();
        await input("Existing Swarm triggers").locator(`option[value="${name}"]`, {hasText:"revision 2"}).waitFor({state:"attached"});
        await btn("Review one Swarm request").click();
        await page.locator("#swarm-run-scope").getByText("8", {exact:true}).waitFor();
        await btn("Queue Swarm request").click();
        await status("Swarm request queued in Hub. Hub run:");
        assert.deepEqual(writes[2].body.reviewed_swarm, {
          revision:2, workspace:"fixture", target:{...expected, policy_revision:8},
        });
        assert.notEqual(writes[1].body.delivery_key, writes[2].body.delivery_key);
        await page.locator("#runs").getByText(name, {exact:true}).waitFor();
        assert.equal(await page.locator("#runs").getByText(name, {exact:true}).count(), 1);
        const sendWorker = (path, body, method = "POST") => fetch(origin + "/v1/workers/" + worker.id + path, {
          method, headers:{authorization:"Bearer " + worker.token,"content-type":"application/json"},
          body:body === undefined ? undefined : JSON.stringify(body),
        });
        const claim = await sendWorker("/claim-swarm-schedule", writes[2].body.reviewed_swarm);
        // A claimant supplies the saved trigger name as well as its reviewed scope.
        assert.equal(claim.status, 422);
        const accepted = await sendWorker("/claim-swarm-schedule", {trigger:name, ...writes[2].body.reviewed_swarm});
        assert.equal(accepted.status, 200);
        const {job} = await accepted.json();
        const local = "swarmrun_" + "e".repeat(32);
        const report = await sendWorker("/runs/" + job.run_id, {
          lease_token:job.lease_token,status:"succeeded",output:{swarmRunId:local},
        });
        assert.equal(report.status, 204);
        const pending = await sendWorker("/scheduled-outcomes", undefined, "GET");
        assert.equal(pending.status, 200);
        assert.ok((await pending.json()).some(binding => binding.run_id === job.run_id && binding.local_run_id === local));
        assert.equal((await sendWorker("/runs/" + job.run_id + "/notice", {
          local_run_id:local, notice:"evaluator_blocked",
        })).status, 204);
        assert.equal((await sendWorker("/runs/" + job.run_id + "/outcome", {
          local_run_id:local, outcome:"completed",
        })).status, 204);
        await page.locator("#refresh-activity").click();
        await page.locator("#runs tr").filter({hasText:name}).getByRole("button", {name:"Review"}).click();
        const detail = page.locator("#run-detail-fields");
        await detail.getByText("Dispatch status", {exact:true}).waitFor();
        await detail.getByText("succeeded", {exact:true}).waitFor();
        await detail.getByText("Workflow outcome", {exact:true}).waitFor();
        await detail.getByText("completed", {exact:true}).waitFor();
        assert.equal(await detail.getByText("Evaluator blocked", {exact:true}).count(), automatic ? 1 : 0);
        await page.locator("#close-run").click();
        if (automatic) {
          const confirm = btn("Rotate Swarm webhook key");
          const review = () => rotation.click();
          await review();
          await page.locator("#swarm-webhook-scope").getByText("2", {exact:true}).waitFor();
          assert.equal(rotations.length, 0);
          await btn("Cancel key rotation").click();
          assert.equal(await confirm.isVisible(), false);
          await review();
          await api(trigger, "PUT", next, 2);
          await confirm.click();
          await status("Swarm trigger changed. Refresh triggers and review key rotation again.");
          const secret = input("New key (shown once)");
          assert.equal(await secret.isVisible(), false);
          await page.locator("#refresh-triggers").click();
          await input("Existing Swarm triggers").locator(`option[value="${name}"]`, {hasText:"revision 3"}).waitFor({state:"attached"});
          const rotate = async () => {
            await review();
            await page.locator("#swarm-webhook-scope").getByText("3", {exact:true}).waitFor();
            await confirm.click();
            await secret.waitFor();
            assert.equal(await page.locator("#swarm-webhook-path").textContent(), "/hooks/demo/" + name);
            const key = await secret.inputValue();
            assert.ok(/^[a-f0-9]{64}$/.test(key), "Expected a one-time webhook key");
            return key;
          };
          const oldKey = await rotate();
          await btn("Hide key").click();
          assert.equal(await secret.inputValue(), "");
          const newKey = await rotate();
          assert.ok(oldKey !== newKey, "Rotation should replace the key");
          await input("Existing Swarm triggers").selectOption("");
          assert.equal(await secret.inputValue(), "");
          assert.equal(await secret.isVisible(), false);
          const hook = (key) => fetch(origin + "/hooks/demo/" + name, {
            method:"POST", headers:{authorization:"Bearer " + key}, body:"Fixture signal",
          });
          assert.equal((await hook(oldKey)).status, 401);
          const received = await hook(newKey);
          assert.equal(received.status, 202);
          assert.equal((await received.json()).run_ids.length, 1);
          assert.deepEqual(rotations, ["2", "3", "3"].map(match => ({path:trigger + "/webhook", match, empty:true})));
        }
        assert.deepEqual(errors, []);
      } finally {
        await page.close();
      }
    }
  } finally {
    await browser.close();
  }
  console.log("Manual Swarm scope, interval scheduling, and authenticated webhook rotation passed");
} finally {
  if (hub.exitCode === null && hub.signalCode === null) {
    hub.kill("SIGTERM");
    await stopped;
  }
  await rm(state, {recursive:true, force:true});
}
