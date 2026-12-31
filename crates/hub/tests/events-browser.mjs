import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createHmac } from "node:crypto";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { createRequire } from "node:module";

const { chromium } = createRequire(import.meta.url)(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const [binary, executablePath] = process.argv.slice(2);
const temp = await mkdtemp(join(tmpdir(), "hub-events-"));
const admin = "synthetic-browser-bootstrap-token";
const signing = "synthetic-browser-github-signing-key";
const project = "browser-project";
const workspace = "ws_browser";
const grantPath = join(temp, "grants.json");
await writeFile(grantPath, JSON.stringify({ version: 1, projects: [{
  organization: "browser", projectSlug: project, environments: {
    fixture: { daemon: "project-worker", cwd: "/fixture/browser", workspaceId: workspace, providers: ["fixture"] },
  },
}] }), { mode: 0o600 });
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("PILSNER_HUB_")));
const hub = spawn(binary, ["--bind", "127.0.0.1:0", "--database", join(temp, "hub.sqlite"), "--project-grants", grantPath], {
  env: { ...env, PILSNER_HUB_BOOTSTRAP_TOKEN: admin,
    PILSNER_HUB_GITHUB_ORG: "browser", PILSNER_HUB_GITHUB_SECRET: signing },
  stdio: ["ignore", "ignore", "pipe"],
});

async function customSchedule(browser, base, width) {
  const page = await browser.newPage({ viewport: { width, height: 844 } });
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on("pageerror", error => errors.push(error.name));
  try {
    const name = "custom-calendar-" + width;
    const draft = `name: ${name}
on: # Retain this comment
  manual.run: {}
run:
  target: { workspace: fixture }
  agent: { provider: fixture }
  prompt: Preview a private fixture calendar.
`;
    const editor = page.getByLabel("YAML", { exact: true });
    const choices = page.getByLabel("Repeat");
    const preview = page.getByRole("button", { name: "Preview schedule" });
    const insert = page.getByRole("button", { name: "Add schedule to draft" });
    const fragment = page.getByLabel("Schedule YAML");
    const rule = page.getByLabel("Recurrence rule");
    const start = page.getByLabel("Local start");
    const startDate = new Date(Math.ceil((Date.now() + 86_400_000) / 60_000) * 60_000);
    const startTime = startDate.toISOString().slice(0, 19);
    const expected = [startDate, new Date(startDate.getTime() + 90 * 60_000)];
    async function openOrg() {
      await page.getByLabel("Organization ID").fill("browser");
      await page.getByLabel("Access key").fill(admin);
      await page.getByRole("button", { name: "Open organization" }).click();
      await page.getByText("Organization open.", { exact: true }).waitFor();
    }
    await page.goto(base);
    await openOrg();
    await page.getByLabel("Existing triggers").selectOption("");
    await page.locator("#trigger-editor").getByLabel("Trigger name", { exact: true }).fill(name);
    await editor.fill(draft);
    await page.getByText("Schedule presets", { exact: true }).click();
    assert.equal(await start.isVisible(), false);
    await choices.selectOption("custom");
    assert.equal(await page.getByLabel("Local time", { exact: true }).isVisible(), false);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    await start.fill(startTime);
    await rule.fill("FREQ=SECONDLY");
    await preview.click();
    await page.getByText("RRULE does not support secondly schedules", { exact: true }).waitFor();
    assert.equal(await insert.isVisible(), false);
    assert.equal(await editor.inputValue(), draft);

    await start.fill("2020-01-01T09:00:00");
    await rule.fill("FREQ=DAILY;COUNT=1");
    await preview.click();
    await page.getByText("No future occurrences found.", { exact: true }).waitFor();
    assert.equal(await page.locator("#schedule-occurrences time").count(), 0);
    await start.fill(startTime);
    await rule.fill("FREQ=MINUTELY;INTERVAL=90;COUNT=2");
    assert.equal(await insert.isVisible(), false, "Editing the rule must invalidate the old preview");
    await preview.click();
    await insert.waitFor();
    const generated = await fragment.textContent();
    assert.ok(generated.includes('start: "' + startTime + '"'));
    assert.ok(generated.includes('rule: "FREQ=MINUTELY;INTERVAL=90;COUNT=2"'));
    const upcoming = selector => page.locator(selector + " time").evaluateAll(items =>
      items.map(item => Date.parse(item.dateTime)));
    assert.deepEqual(await upcoming("#schedule-occurrences"), expected.map(date => date.getTime()));
    assert.equal(await editor.inputValue(), draft);
    await insert.click();
    const saved = await editor.inputValue();
    assert.equal(saved.replace(generated, ""), draft);
    await page.getByRole("button", { name: "Save trigger" }).click();
    try {
      await page.getByText("Saved revision 1.", { exact: true }).waitFor();
    } catch (error) {
      throw new Error("Custom calendar save failed: " + await page.locator("#editor-status").textContent(),
        { cause: error });
    }

    await page.reload();
    await openOrg();
    await page.getByLabel("Existing triggers").selectOption(name);
    assert.equal(await editor.inputValue(), saved);
    await page.getByRole("button", { name: "Review saved schedule" }).click();
    await page.getByText("Saved revision 1: Calendar times in UTC.", { exact: false }).waitFor();
    assert.deepEqual(await upcoming("#saved-schedule-occurrences"), expected.map(date => date.getTime()));
    await page.getByText("Schedule presets", { exact: true }).click();
    await choices.selectOption("custom");
    await start.fill(startTime);
    await rule.fill("FREQ=DAILY");
    await preview.click();
    await page.getByText("Existing schedules are kept.", { exact: false }).waitFor();
    assert.equal(await insert.isVisible(), false);
    assert.equal(await editor.inputValue(), saved);
    assert.deepEqual(errors, []);
    console.log(`Hub custom calendar browser journey passed at ${width}px`);
  } finally {
    await page.close();
  }
}

async function exercise(base) {
  const prefix = "/v1/organizations/browser";
  async function post(path, body, token = admin, method = "POST") {
    const response = await fetch(base + path, {
      method,
      headers: { authorization: "Bearer " + token, "content-type": "application/json", "if-match": "0" },
      body: typeof body === "string" ? body : JSON.stringify(body),
    });
    assert.ok(response.ok, await response.clone().text());
    const data = await response.text();
    return data ? JSON.parse(data) : null;
  }
  await post("/v1/organizations", { id: "browser", title: "Browser fixture" });
  const catalog = await post(prefix + "/workers", { name: "calendar-worker", workspaces: ["fixture"] });
  const report = (worker, workspace) => post("/v1/workers/" + worker.id + "/launch-catalog", [
    { workspace, providers: [{ id: "fixture", modes: [], models: {} }] },
  ], worker.token);
  const approver = await post(prefix + "/keys", { scopes: ["cli:authorize", "projects:read", "daemons:enroll"] });
  const reviewer = (await post(prefix + "/keys", { scopes: ["activity"] })).token;
  const operator = (await post(prefix + "/keys", { scopes: ["activity", "dispatch"] })).token;
  const { receipt_id: receipt } = await post(prefix + "/events", {
    delivery_key: "browser-1",
    event: { source: "github.issue_created", body: "PRIVATE-EVENT-BODY" },
  }, operator);

  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-crash-reporter"] });
  try {
    for (const width of [1100, 390]) {
      await report(catalog, "fixture");
      await customSchedule(browser, base, width);
    }
    const page = await browser.newPage({ viewport: { width: 420, height: 900 } });
    page.setDefaultTimeout(5000);
    await page.goto(base);
    await page.getByLabel("Organization ID").fill("browser");
    const login = await post("/api/v1/cli-authorizations", {});
    const approval = await browser.newPage({ viewport: { width: 390, height: 844 } });
    await approval.goto(login.verificationUriComplete);
    assert.equal(approval.url(), base + "/cli-login");
    assert.equal(await approval.locator("#user-code").textContent(), login.userCode);
    assert.equal(await approval.locator("img").evaluate(img => img.naturalWidth > 0), true);
    assert.equal(await approval.locator("input:checked").count(), 1);
    const enrollment = approval.getByRole("checkbox", { name: "Enroll Hub workers" });
    assert.equal(await enrollment.isChecked(), false);
    await enrollment.check();
    await approval.getByLabel("Organization ID").fill("browser");
    await approval.getByLabel("Organization approval key").fill(approver.token);
    await approval.getByLabel("Organization approval key").press("Enter");
    assert.equal(await approval.locator("#login-status").textContent(), "");
    await approval.getByRole("button", { name: "Approve", exact: true }).click();
    await approval.getByText("Login approved. Return to your terminal.", {exact:true}).waitFor();
    assert.equal(await approval.getByLabel("Organization approval key").inputValue(), "");
    assert.equal(await approval.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    await approval.close();
    await new Promise(resolve => setTimeout(resolve, login.interval * 1000));
    const granted = await post("/api/v1/cli-authorizations/poll", { deviceCode: login.deviceCode });
    assert.equal(granted.status, "authorized");
    const issued = await post("/api/v1/daemons/enrollment-tokens", undefined, granted.credential);
    const registration = await post("/v1/workers/enroll", { name: "browser-identity" }, issued.token);
    assert.match(registration.id, /^[0-9a-f-]{36}$/);
    const access = page.getByLabel("Access key");
    const open = page.getByRole("button", { name: "Open organization" });
    const review = page.getByRole("button", { name: "Review github.issue_created receipt " + receipt });
    const dispatch = page.getByRole("button", { name: "Dispatch again" });
    async function replay() {
      const [response] = await Promise.all([
        page.waitForResponse(response => response.request().method() === "POST" &&
          new URL(response.url()).pathname === prefix + "/activity/unmatched/" + receipt + "/replay",
          { timeout: 30_000 }),
        dispatch.click(),
      ]);
      return response;
    }
    const details = page.getByRole("heading", { name: "Event details" });
    await access.fill(reviewer);
    await open.click();
    await review.click();
    await page.getByText("Enable a trigger", { exact: false }).waitFor();
    assert.equal(await details.evaluate(el => el === document.activeElement), true);
    assert.equal(await dispatch.isVisible(), false);
    assert.equal(await page.getByText("PRIVATE-EVENT-BODY").count(), 0);
    await page.getByText("Schedule presets", { exact: true }).click();
    const preview = page.getByRole("button", { name: "Preview schedule" });
    await preview.click();
    await page.getByText("credential does not grant this operation", { exact: true }).waitFor();
    assert.equal(await page.locator("#schedule-result").isVisible(), false);
    await access.fill(operator);
    await details.waitFor({ state: "hidden" });
    await open.click();
    await review.click();
    const unmatched = await replay();
    assert.equal(unmatched.ok(), false, "Replay must refuse a receipt without an active trigger");
    await page.getByText("No current trigger can queue this event.", { exact: false }).waitFor();
    await report(catalog, "fixture");
    await post(prefix + "/triggers/route", `name: route
on:
  github.issue_created:
    filters: { from_users: ["*"] }
run:
  target: { workspace: fixture }
  agent: { provider: fixture }
  prompt: Review fixture.
`, admin, "PUT");
    const admittedReplay = await replay();
    assert.ok(admittedReplay.ok(), "Replay refused with HTTP " + admittedReplay.status());
    assert.equal((await admittedReplay.json()).run_ids.length, 1);
    await page.getByText("Runs recorded: 1.", { exact: false }).waitFor();
    await dispatch.waitFor({ state: "hidden" });
    await page.locator("#runs tr").waitFor();
    assert.equal(await page.locator("#runs tr").count(), 1);
    const reviewed = page.getByRole("button", { name: "Review replay github.issue_created receipt " + receipt });
    await reviewed.waitFor();
    await page.getByRole("button", { name: "Close", exact: true }).click();
    assert.equal(await reviewed.evaluate(el => el === document.activeElement), true);

    const worker = await post(prefix + "/workers", { name: "synthetic-worker", workspaces: ["reply-fixture"] });
    await report(worker, "reply-fixture");
    await post(prefix + "/triggers/reply", `name: reply
on:
  github.issue_created:
    filters: { repo: private-target/private-fixture, from_users: ["*"] }
run:
  target: { workspace: reply-fixture }
  agent: { provider: fixture }
  prompt: PRIVATE-REPLY-PROMPT
  reply: true
`, admin, "PUT");
    const inbound = JSON.stringify({
      action: "opened", sender: { login: "synthetic-sender" },
      repository: { full_name: "private-target/private-fixture" },
      issue: { title: "PRIVATE-REPLY-TITLE", number: 204, body: "PRIVATE-REPLY-BODY" },
    });
    const admitted = await fetch(base + "/integrations/github/events", {
      method: "POST", body: inbound, headers: {
        "x-github-event": "issues", "x-github-delivery": "browser-signed-1",
        "x-hub-signature-256": "sha256=" + createHmac("sha256", signing).update(inbound).digest("hex"),
      },
    });
    assert.ok(admitted.ok, await admitted.text());
    await access.fill(reviewer);
    await open.click();
    const replyRow = page.locator("#runs tr").filter({ has: page.getByRole("cell", { name: "reply", exact: true }) });
    const replyStatus = replyRow.locator("summary");
    await replyRow.getByText("Waiting for run", { exact: true }).waitFor();
    await replyStatus.focus();
    await replyStatus.press("Enter");
    await replyRow.getByText("Send attempts: 0", { exact: true }).waitFor();
    await page.locator("#runs").getByText("No reply queued", { exact: true }).first().waitFor();
    const { job } = await post("/v1/workers/" + worker.id + "/claim", {}, worker.token);
    assert.equal(job.prompt, "PRIVATE-REPLY-PROMPT");
    await post("/v1/workers/" + worker.id + "/runs/" + job.run_id, {
      lease_token: job.lease_token, status: "failed", output: { error: "PRIVATE-REPLY-ERROR" },
    }, worker.token);
    const [summaryResponse] = await Promise.all([
      page.waitForResponse(response => {
        const url = new URL(response.url());
        return url.pathname === prefix + "/activity" && url.searchParams.get("summary") === "true"
          && url.searchParams.get("view") === "runs";
      }),
      page.locator("#refresh-activity").click(),
    ]);
    const summary = await summaryResponse.json();
    await replyRow.getByText("Ready to send", { exact: true }).waitFor();
    await replyStatus.click();
    await replyRow.getByText("The reply is queued for delivery.", { exact: true }).waitFor();
    const visible = await page.locator("#runs").innerText();
    assert.ok(!summary.runs.some(row => Object.hasOwn(row, "details")));
    for (const secret of ["PRIVATE-REPLY", "private-target", job.lease_token, worker.token]) {
      assert.ok(!visible.includes(secret) && !JSON.stringify(summary).includes(secret));
    }
    const runReview = replyRow.getByRole("button", { name: /Review run reply/ });
    const runDetail = page.locator("#run-detail");
    const runDetailsTitle = page.getByRole("heading", { name: "Run details" });
    const publicUrlBeforeRun = page.url();
    await runReview.click();
    await runDetail.getByText("synthetic-worker", { exact: true }).waitFor();
    assert.equal(await runDetailsTitle.evaluate(el => el === document.activeElement), true);
    assert.match(await runDetail.getByText("Duration", { exact: true }).locator("+ dd").innerText(), /[smhd]$/);
    assert.equal(page.url(), publicUrlBeforeRun);
    const runState = await page.evaluate(() => history.state);
    assert.deepEqual(Object.keys(runState), ["runEntry"]);
    assert.ok(!JSON.stringify(runState).includes(job.run_id));
    assert.ok(!(await runDetail.innerText()).includes("PRIVATE-REPLY"));
    const nextRun = runDetail.getByRole("button", { name: "Next run" });
    const previousRun = runDetail.getByRole("button", { name: "Previous run" });
    await ((await nextRun.isEnabled()) ? nextRun : previousRun).click();
    await runDetail.getByText("Unassigned", { exact: true }).waitFor();
    assert.equal(page.url(), publicUrlBeforeRun);
    await page.goBack();
    await runDetail.getByText("synthetic-worker", { exact: true }).waitFor();
    await page.goBack();
    await runDetail.waitFor({ state: "hidden" });
    assert.equal(await runReview.evaluate(el => el === document.activeElement), true);
    await page.goForward();
    await runDetail.getByText("synthetic-worker", { exact: true }).waitFor();
    await runDetail.getByRole("button", { name: "Close", exact: true }).click();
    await runDetail.waitFor({ state: "hidden" });
    assert.equal(await runReview.evaluate(el => el === document.activeElement), true);
    const unavailable = "**/activity/runs/" + job.run_id;
    await page.route(unavailable, route =>
      route.fulfill({ status: 503, json: { error: "Fixture run temporarily unavailable" } }), { times: 1 });
    await runReview.click();
    await runDetail.getByText("Fixture run temporarily unavailable", { exact: true }).waitFor();
    await runDetail.getByRole("button", { name: "Retry", exact: true }).click();
    await runDetail.getByText("synthetic-worker", { exact: true }).waitFor();
    await runDetail.getByRole("button", { name: "Close", exact: true }).click();
    await runDetail.waitFor({ state: "hidden" });
    for (const [patch, label] of [
      [{ status: "running", idle_deadline_ms: job.deadline_ms }, "Idle deadline"],
      [{ status: "timed_out", timeout_kind: "idle" }, "Agent was idle"],
      [{ status: "timed_out", timeout_kind: "runtime" }, "Maximum runtime reached"],
    ]) {
      await page.route(unavailable, async route => {
        const response = await route.fetch();
        const summary = await response.json();
        assert.ok(!Object.hasOwn(summary, "details"));
        await route.fulfill({ response, json: { ...summary, ...patch } });
      }, { times: 1 });
      await runReview.click();
      await runDetail.getByText(label, { exact: true }).waitFor();
      assert.ok(!(await runDetail.innerText()).includes("PRIVATE-REPLY"));
      await runDetail.getByRole("button", { name: "Close", exact: true }).click();
      await runDetail.waitFor({ state: "hidden" });
    }
    const workerFilter = page.getByLabel("Worker name");
    await workerFilter.fill("synthetic-worker");
    await workerFilter.press("Tab");
    await page.locator("#runs td").getByText("synthetic-worker", { exact: true }).waitFor();
    assert.equal(await page.locator("#runs tr").count(), 1);
    await runReview.click();
    await runDetail.getByText("synthetic-worker", { exact: true }).waitFor();
    await page.goBack();
    await runDetail.waitFor({ state: "hidden" });
    assert.equal(await workerFilter.inputValue(), "synthetic-worker");
    assert.equal(await page.locator("#runs tr").count(), 1);
    await workerFilter.fill("");
    await workerFilter.press("Tab");
    const search = page.getByRole("searchbox", { name: "Search activity" });
    await search.fill("REPLY-FIXTURE");
    await search.press("Enter");
    await page.getByText("No unmatched events on this page.", { exact: true }).waitFor();
    await replyRow.waitFor();
    assert.equal(await page.locator("#runs tr").count(), 1);
    await search.fill("PRIVATE-REPLY-ERROR");
    await search.press("Enter");
    await page.getByText("No runs on this page.", { exact: true }).waitFor();
    assert.equal(await page.locator("#runs tr").count(), 0);
    await search.fill("");
    await search.press("Enter");
    await replyRow.waitFor();
    // A new filter supersedes an in-flight record and discards its private history.
    let markWaiting, release;
    const waiting = new Promise(resolve => { markWaiting = resolve; });
    const gate = new Promise(resolve => { release = resolve; });
    const runEndpoint = "**/activity/runs/" + job.run_id;
    const holdDetail = async route => {
      markWaiting();
      await gate;
      await route.continue();
    };
    await page.route(runEndpoint, holdDetail);
    try {
      const done = page.waitForResponse(response => response.url().endsWith("/activity/runs/" + job.run_id));
      await runReview.click();
      await waiting;
      await search.fill("PRIVATE-REPLY-ERROR");
      await search.press("Enter");
      await runDetail.waitFor({ state: "hidden" });
      release();
      await (await done).finished();
      assert.equal(await runDetail.isVisible(), false);
      assert.equal(await page.evaluate(() => history.state), null);
    } finally {
      release();
      await page.unroute(runEndpoint, holdDetail);
    }
    await search.fill("");
    await search.press("Enter");
    await replyRow.waitFor();
    await page.setViewportSize({ width: 1100, height: 900 });
    await page.getByRole("columnheader", { name: "Completion reply" }).waitFor();
    await page.setViewportSize({ width: 420, height: 900 });

    await access.fill(admin);
    await open.click();
    await page.getByText("Organization open.", { exact: true }).waitFor();
    const editor = page.getByLabel("YAML", { exact: true });
    const choosePreset = page.getByLabel("Repeat");
    const zone = page.getByLabel("Time zone", { exact: true });
    const insert = page.getByRole("button", { name: "Add schedule to draft" });
    const draft = (await editor.inputValue()).replace("on:\n", "on: # Preserve this comment\n");
    await editor.fill(draft);
    await page.getByLabel("Local time", { exact: true }).fill("08:15");
    await page.getByLabel("Additional local times").fill("16:45");
    await zone.fill("Asia/Kathmandu");
    for (const [preset, interval] of [["minutely", 60000], ["hourly", 3600000]]) {
      await choosePreset.selectOption(preset);
      assert.equal(await page.getByLabel("Local time", { exact: true }).isVisible(), false);
      assert.equal(await page.getByLabel("Additional local times").isVisible(), false);
      await preview.click();
      await page.getByRole("heading", { name: "Next occurrences in Asia/Kathmandu", exact: true }).waitFor();
      const fragment = await page.locator("#schedule-fragment").textContent();
      assert.match(fragment, /start: "1970-01-01T00:00:00"/);
      assert.ok(fragment.includes('rule: "FREQ=' + preset.toUpperCase() + '"'));
      const times = await page.locator("#schedule-occurrences time").evaluateAll(items => items.map(item => item.dateTime));
      assert.equal(times.length, 3);
      for (let i = 0; i < times.length; i++) {
        assert.match(times[i], preset === "hourly" ? /T\d\d:15:00Z$/ : /:00Z$/);
        if (i) assert.equal(Date.parse(times[i]) - Date.parse(times[i - 1]), interval);
      }
      assert.equal(await editor.inputValue(), draft);
    }
    const subdaily = await page.locator("#schedule-fragment").textContent();
    await insert.click();
    assert.equal((await editor.inputValue()).replace(subdaily, ""), draft);
    await editor.fill(draft);
    await choosePreset.selectOption("monthly");
    assert.equal(await page.getByLabel("Local time", { exact: true }).isVisible(), true);
    await page.getByLabel("Local time", { exact: true }).fill("09:00");
    const calendarKind = page.getByLabel("Calendar date");
    await calendarKind.selectOption("weekday");
    await page.getByLabel("Which week").selectOption("-1");
    await page.getByLabel("Weekday of month").selectOption("friday");
    await zone.fill("UTC");
    await preview.click();
    await page.getByRole("heading", { name: "Next occurrences in UTC", exact: true }).waitFor();
    assert.match(await page.locator("#schedule-fragment").textContent(), /FREQ=MONTHLY;BYDAY=-1FR/);
    for (const value of await page.locator("#schedule-occurrences time").evaluateAll(items => items.map(item => item.dateTime))) {
      const day = new Date(value);
      const nextWeek = new Date(day.getTime() + 7 * 86400000);
      assert.equal(day.getUTCDay(), 5);
      assert.notEqual(day.getUTCMonth(), nextWeek.getUTCMonth());
    }
    await calendarKind.selectOption("day");
    await page.getByLabel("Day of month", { exact: true }).fill("31");
    await preview.click();
    await page.getByRole("heading", { name: "Next occurrences in UTC", exact: true }).waitFor();
    assert.match(await page.locator("#schedule-fragment").textContent(), /FREQ=MONTHLY;BYMONTHDAY=31/);
    for (const value of await page.locator("#schedule-occurrences time").evaluateAll(items => items.map(item => item.dateTime))) {
      assert.equal(new Date(value).getUTCDate(), 31);
    }

    await choosePreset.selectOption("yearly");
    await page.getByLabel("Month", { exact: true }).selectOption("2");
    await page.getByLabel("Day of month", { exact: true }).fill("30");
    await preview.click();
    await page.getByText("That day does not occur in the selected month.", { exact: true }).waitFor();
    await page.getByLabel("Day of month", { exact: true }).fill("29");
    await preview.click();
    await page.getByRole("heading", { name: "Next occurrences in UTC", exact: true }).waitFor();
    assert.match(await page.locator("#schedule-fragment").textContent(), /FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=29/);
    for (const value of await page.locator("#schedule-occurrences time").evaluateAll(items => items.map(item => item.dateTime))) {
      assert.match(value, /^\d{4}-02-29T/);
    }
    assert.equal(await editor.inputValue(), draft);
    await choosePreset.selectOption("weekly");

    await page.getByRole("group", { name: "Days of the week" }).getByRole("checkbox", { name: "Friday" }).check();
    await page.getByLabel("Local time", { exact: true }).fill("08:15");
    await page.getByLabel("Additional local times").fill("16:45");
    await zone.fill("Invalid/Zone");
    await preview.click();
    await page.getByText("Enter a valid IANA time zone", { exact: false }).waitFor();
    assert.equal(await editor.inputValue(), draft);
    const extraTimes = page.getByLabel("Additional local times");
    const diagonal = Array.from({ length: 24 }, (_, n) => {
      const part = String(n).padStart(2, "0");
      return part + ":" + part;
    });
    await zone.fill("UTC");
    await page.getByLabel("Local time", { exact: true }).fill(diagonal[0]);
    await extraTimes.fill(diagonal.slice(1).join(", "));
    await preview.click();
    await page.getByRole("heading", { name: "Next occurrences in UTC", exact: true }).waitFor();
    const wideRule = await page.locator("#schedule-fragment").textContent();
    assert.match(wideRule, /FREQ=DAILY;BYDAY=MO,FR;/);
    assert.match(wideRule, /BYSETPOS=[^"]*,-1"/);
    for (const row of await page.locator("#schedule-occurrences time").evaluateAll(items => items.map(item => item.dateTime))) {
      assert.ok(diagonal.includes(row.slice(11, 16)), row);
      assert.ok([1, 5].includes(new Date(row).getUTCDay()));
    }
    await page.getByLabel("Local time", { exact: true }).fill("08:15");
    await extraTimes.fill("16:45");
    await zone.fill("America/New_York");
    await preview.click();
    await page.getByRole("heading", { name: "Next occurrences in America/New_York" }).waitFor();
    const next = await page.locator("#schedule-occurrences time").evaluateAll(items =>
      items.map(item => ({ local: item.textContent, utc: item.dateTime })));
    assert.equal(next.length, 3);
    for (let i = 0; i < next.length; i++) {
      assert.match(next[i].local, / (08:15|16:45):00-0[45]:00 /);
      assert.ok([1, 5].includes(new Date(next[i].utc).getUTCDay()));
      if (i) assert.ok(next[i].utc > next[i - 1].utc);
    }
    const fragment = await page.locator("#schedule-fragment").textContent();
    assert.match(fragment, /FREQ=WEEKLY;BYDAY=MO,FR;BYHOUR=8,16;BYMINUTE=15,45;BYSECOND=0;BYSETPOS=1,4,5,8/);
    assert.equal(await editor.inputValue(), draft);
    await insert.click();
    const inserted = await editor.inputValue();
    assert.equal(inserted.replace(fragment, ""), draft);
    const example = await post(prefix + "/workers", { name: "review-worker", workspaces: ["my-workspace"] });
    await post("/v1/workers/" + example.id + "/launch-catalog", [
      {workspace: "my-workspace", providers: [{id: "codex", modes: [], models: {}}]},
    ], example.token);
    await page.getByRole("button", { name: "Validate", exact: true }).click();
    await page.getByText("The trigger is valid.", { exact: true }).waitFor();
    await page.getByRole("button", { name: "Save trigger" }).click();
    await page.getByText("Saved revision 1.", { exact: true }).waitFor();
    await page.reload();
    await page.getByLabel("Organization ID").fill("browser");
    await access.fill(admin);
    await open.click();
    await page.getByText("Organization open.", { exact: true }).waitFor();
    await page.getByLabel("Existing triggers").selectOption("review");
    assert.equal(await editor.inputValue(), inserted);
    const advanced = inserted.replace("FREQ=WEEKLY;BYDAY=MO,FR", "FREQ=MONTHLY;BYDAY=-1FR");
    await editor.fill(advanced);
    const savedSchedule = page.getByRole("button", { name: "Review saved schedule" });
    await savedSchedule.click();
    await page.getByText("Saved revision 1: Calendar times in America/New_York.", { exact: false }).waitFor();
    const savedTimes = await page.locator("#saved-schedule-occurrences time").evaluateAll(items =>
      items.map(item => ({ local: item.textContent, utc: item.dateTime })));
    assert.equal(savedTimes.length, 3);
    for (let i = 0; i < savedTimes.length; i++) {
      assert.match(savedTimes[i].local, / (08:15|16:45):00\.000-0[45]:00 /);
      assert.ok([1, 5].includes(new Date(savedTimes[i].utc).getUTCDay()));
      if (i) assert.ok(savedTimes[i].utc > savedTimes[i - 1].utc);
    }
    assert.equal(await editor.inputValue(), advanced);
    await page.getByLabel("Existing triggers").selectOption("");
    assert.equal(await savedSchedule.isVisible(), false);
    await page.getByLabel("Existing triggers").selectOption("review");
    await editor.fill(advanced);
    await page.getByText("Schedule presets", { exact: true }).click();
    await choosePreset.selectOption("weekdays");
    await preview.click();
    await page.getByText("Existing schedules are kept.", { exact: false }).waitFor();
    assert.equal(await insert.isVisible(), false);
    assert.equal(await editor.inputValue(), advanced);

    for (let i = 0; i < 26; i++) {
      await post(prefix + "/events", {
        delivery_key: "paged-run-" + i,
        event: { source: "github.issue_created", body: "PRIVATE-PAGE-RUN" },
      }, operator);
      await post(prefix + "/events", {
        delivery_key: "paged-unmatched-" + i,
        event: { source: "slack.mention", body: "PRIVATE-PAGE-EVENT" },
      }, operator);
    }
    const runPages = page.getByRole("group", { name: "Run pages" });
    const eventPages = page.getByRole("group", { name: "Unmatched event pages" });
    const nextPage = group => group.getByRole("button", { name: "Next" });
    const previousPage = group => group.getByRole("button", { name: "Previous" });
    const source = page.locator("#activity-provider");
    const github = source.getByRole("checkbox", { name: "GitHub" });
    const slack = source.getByRole("checkbox", { name: "Slack" });
    await access.fill(reviewer);
    await open.click();
    await runPages.getByText("Page 1", { exact: true }).waitFor();
    assert.equal(await page.locator("#runs tr").count(), 25);

    // Run navigation crosses page boundaries without changing the shareable URL.
    const publicPagedUrl = page.url();
    const firstPageLast = page.locator("#runs button[data-run]").last();
    const boundaryId = await firstPageLast.getAttribute("data-run");
    await firstPageLast.click();
    await runDetail.getByText(boundaryId, { exact: true }).waitFor();
    await nextRun.click();
    await runPages.getByText("Page 2", { exact: true }).waitFor();
    const secondId = await page.locator("#runs button[data-run]").first().getAttribute("data-run");
    await runDetail.getByText(secondId, { exact: true }).waitFor();
    assert.equal(page.url(), publicPagedUrl);
    assert.deepEqual(Object.keys(await page.evaluate(() => history.state)), ["runEntry"]);
    await page.goBack();
    await runPages.getByText("Page 1", { exact: true }).waitFor();
    await runDetail.getByText(boundaryId, { exact: true }).waitFor();
    await page.goForward();
    await runPages.getByText("Page 2", { exact: true }).waitFor();
    await runDetail.getByText(secondId, { exact: true }).waitFor();
    await runDetail.getByRole("button", { name: "Close", exact: true }).click();
    await runDetail.waitFor({ state: "hidden" });
    await runPages.getByText("Page 1", { exact: true }).waitFor();
    await firstPageLast.evaluate(el => {
      if (el !== document.activeElement) throw new Error("original review button did not regain focus");
    });
    await page.goForward();
    await runDetail.getByText(boundaryId, { exact: true }).waitFor();
    await page.goForward();
    await runDetail.getByText(secondId, { exact: true }).waitFor();
    await previousRun.click();
    await runPages.getByText("Page 1", { exact: true }).waitFor();
    await runDetail.getByText(boundaryId, { exact: true }).waitFor();
    await runDetail.getByRole("button", { name: "Close", exact: true }).click();
    await runDetail.waitFor({ state: "hidden" });
    await runPages.getByText("Page 1", { exact: true }).waitFor();
    assert.equal(await firstPageLast.evaluate(el => el === document.activeElement), true);

    await nextPage(runPages).click();
    await runPages.getByText("Page 2", { exact: true }).waitFor();
    assert.equal(await nextPage(runPages).isDisabled(), true);
    await eventPages.getByText("Page 1", { exact: true }).waitFor();
    assert.deepEqual(Object.keys(await page.evaluate(() => history.state)), ["activityPage"]);
    assert.equal(page.url(), publicPagedUrl);
    await page.goBack();
    await runPages.getByText("Page 1", { exact: true }).waitFor();
    await page.goForward();
    await runPages.getByText("Page 2", { exact: true }).waitFor();
    await previousPage(runPages).click();
    await runPages.getByText("Page 1", { exact: true }).waitFor();
    await nextPage(eventPages).click();
    await eventPages.getByText("Page 2", { exact: true }).waitFor();
    assert.equal(await nextPage(eventPages).isDisabled(), true);
    await page.goBack();
    await eventPages.getByText("Page 1", { exact: true }).waitFor();
    await runPages.getByText("Page 1", { exact: true }).waitFor();
    await page.goForward();
    await eventPages.getByText("Page 2", { exact: true }).waitFor();
    await firstPageLast.click();
    await runDetail.getByText(boundaryId, { exact: true }).waitFor();
    await previousPage(eventPages).click();
    await eventPages.getByText("Page 1", { exact: true }).waitFor();
    await runDetail.waitFor({ state: "hidden" });
    await page.goBack();
    await eventPages.getByText("Page 2", { exact: true }).waitFor();
    await runDetail.getByText(boundaryId, { exact: true }).waitFor();
    await page.goForward();
    await eventPages.getByText("Page 1", { exact: true }).waitFor();
    await runDetail.waitFor({ state: "hidden" });
    assert.equal(page.url(), publicPagedUrl);
    await source.locator("summary").press("Enter");
    await slack.check();
    await eventPages.getByText("Page 1", { exact: true }).waitFor();
    await page.getByText("No runs on this page.", { exact: true }).waitFor();
    await github.check();
    await runPages.getByText("Page 1", { exact: true }).waitFor();
    await eventPages.getByText("Page 1", { exact: true }).waitFor();
    assert.equal(await page.locator("#runs tr").count(), 25);
    assert.equal(await page.locator("#unmatched tr").count(), 25);
    assert.equal(new URLSearchParams(new URL(page.url()).hash.slice(10)).get("provider"), "github,slack");
    await page.goBack();
    assert.equal(await github.isChecked(), false);
    assert.equal(await slack.isChecked(), true);
    await page.getByText("No runs on this page.", { exact: true }).waitFor();
    await page.goForward();
    assert.equal(await github.isChecked(), true);
    assert.equal(await slack.isChecked(), true);
    await slack.uncheck();

    // Hold a request until the newer controls have produced visible results.
    async function holdRunRequest(label, predicate, setOld, change, confirm) {
      let release, seen;
      const arrived = new Promise(resolve => { seen = resolve; });
      const gate = new Promise(resolve => { release = resolve; });
      const isOld = url => {
        const parsed = new URL(url);
        return parsed.pathname === prefix + "/activity" && parsed.searchParams.get("view") === "runs"
          && predicate(parsed.searchParams);
      };
      const handler = async route => {
        if (!isOld(route.request().url())) return route.continue();
        seen();
        await gate;
        await route.continue();
      };
      const pattern = "**/v1/organizations/browser/activity?**";
      await page.route(pattern, handler);
      try {
        const old = page.waitForResponse(response => isOld(response.url()));
        await setOld();
        await arrived;
        await change();
        await confirm();
        release();
        await (await old).finished();
        await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
        await confirm();
        assert.equal(await page.locator("#runs tr").count(), 0, label);
      } finally {
        release();
        await page.unroute(pattern, handler);
      }
    }
    const status = page.locator("#filter");
    const queued = status.getByRole("checkbox", { name: "Queued" });
    const succeeded = status.getByRole("checkbox", { name: "Succeeded" });
    const failed = status.getByRole("checkbox", { name: "Failed" });
    await status.locator("summary").click();
    await failed.check();
    await replyRow.waitFor();
    assert.equal(await page.locator("#runs tr").count(), 1);
    await queued.check();
    await runPages.getByText("Page 1", { exact: true }).waitFor();
    assert.equal(await page.locator("#runs tr").count(), 25);
    assert.equal(new URLSearchParams(new URL(page.url()).hash.slice(10)).get("status"), "queued,failed");
    await status.getByRole("button", { name: "Any failure" }).click();
    await replyRow.waitFor();
    assert.equal(await page.locator("#runs tr").count(), 1);
    await status.getByRole("button", { name: "Clear selection" }).click();
    await holdRunRequest("stale status", params => params.get("status") === "queued",
      () => queued.check(), async () => { await succeeded.check(); await queued.uncheck(); },
      () => page.getByText("No runs on this page.", { exact: true }).waitFor());
    await post("/v1/organizations", { id: "other-browser", title: "Other fixture organization" });
    const other = (await post("/v1/organizations/other-browser/keys", { scopes: ["activity"] })).token;
    await succeeded.uncheck();
    await holdRunRequest("stale organization", params => params.get("status") === "queued",
      () => queued.check(), async () => {
        await page.getByLabel("Organization ID").fill("other-browser");
        await access.fill(other);
        await open.click();
      }, () => page.getByText("No runs on this page.", { exact: true }).waitFor());
    assert.equal(await page.getByText("PRIVATE-PAGE", { exact: false }).count(), 0);

    const view = page.locator("#activity-view");
    const direction = page.locator("#activity-direction");
    const sort = page.locator("#activity-sort");
    await view.selectOption("runs");
    await direction.selectOption("asc");
    await sort.selectOption("status");
    await sort.selectOption("duration");
    await page.goBack();
    assert.equal(await sort.inputValue(), "status");
    await page.goForward();
    assert.equal(await sort.inputValue(), "duration");
    await page.getByText("No runs on this page.", { exact: true }).waitFor();
    const ranked = new URL(page.url());
    assert.match(ranked.hash, /view=runs/);
    assert.match(ranked.hash, /dir=asc/);
    assert.match(ranked.hash, /sort=duration/);
    await search.fill("PRIVATE-LINK-SEARCH");
    await search.press("Enter");
    assert.equal(page.url(), ranked.href);
    await page.locator("#activity-worker").fill("private-worker-filter");
    await page.locator("#activity-worker").press("Tab");
    assert.equal(page.url(), ranked.href);
    await view.selectOption("unmatched");
    const unmatchedLink = page.url();
    assert.ok(!unmatchedLink.includes("sort=") && !unmatchedLink.includes("status="));
    await page.goBack();
    assert.equal(await view.inputValue(), "runs");
    assert.equal(await sort.inputValue(), "duration");
    assert.equal(await search.inputValue(), "");
    assert.equal(await page.locator("#activity-worker").inputValue(), "");
    assert.equal(await page.getByLabel("Organization ID").inputValue(), "other-browser");
    await page.getByText("No runs on this page.", { exact: true }).waitFor();
    assert.equal(await page.locator("#runs tr").count(), 0);
    await page.goForward();
    assert.equal(await view.inputValue(), "unmatched");
    assert.equal(await page.locator("#runs-section").isVisible(), false);
    assert.equal(await page.evaluate(() => history.state), null);

    const shared = await browser.newPage();
    try {
      const untrusted = new URL(unmatchedLink);
      untrusted.searchParams.set("token", "PRIVATE-URL-TOKEN");
      untrusted.hash += "&q=PRIVATE-URL-SEARCH&worker=private-url-worker";
      const sanitized = new URLSearchParams(untrusted.hash.slice(10));
      sanitized.set("provider", " non-existent , github , github ");
      sanitized.set("status", "failed,queued");
      sanitized.set("selected", job.run_id);
      untrusted.hash = "activity?" + sanitized;
      await shared.goto(untrusted.href);
      assert.equal(shared.url(), unmatchedLink);
      assert.equal(await shared.locator("#activity-view").inputValue(), "unmatched");
      assert.equal(await shared.locator("#activity-direction").inputValue(), "asc");
      await shared.locator("#activity-provider summary").click();
      assert.equal(await shared.getByRole("checkbox", { name: "GitHub" }).isChecked(), true);
      assert.equal(await shared.getByRole("checkbox", { name: "Slack" }).isChecked(), false);
      assert.equal(await shared.getByLabel("Access key").inputValue(), "");
      assert.equal(await shared.locator("#unmatched tr").count(), 0);
      assert.equal(await shared.locator("#run-detail").isVisible(), false);
      await shared.getByLabel("Organization ID").fill("browser");
      await shared.getByLabel("Access key").fill(reviewer);
      await shared.getByRole("button", { name: "Open organization" }).click();
      await shared.locator("#unmatched-page").getByText("Page 1", { exact: true }).waitFor();
      assert.equal(await shared.locator("#runs-section").isVisible(), false);
    } finally {
      await shared.close();
    }

    // Exercise a long cursor trail without creating hundreds of database rows.
    // The route is confined to the browser fixture organization; opening another
    // organization must still render the real empty result.
    const privateCursor = "PRIVATE-TRAIL-CURSOR";
    const pagedActivity = url => url.pathname === prefix + "/activity" && url.searchParams.get("view") === "runs";
    await page.route(pagedActivity, async route => {
      const cursor = new URL(route.request().url()).searchParams.get("cursor");
      const index = cursor ? Number(cursor.slice(privateCursor.length)) : 0;
      await route.fulfill({ json: {
        runs: [{
          run_id: "PRIVATE-TRAIL-RUN-" + index, trigger: "Private trail row " + index,
          source: "github.issue_created", workspace: "private trail", status: "queued",
          duration_ms: 0, created_ms: 0,
        }],
        next_cursor: index < 39 ? privateCursor + (index + 1) : null,
      } });
    });
    try {
      await page.goto(base);
      await page.getByLabel("Organization ID").fill("browser");
      await access.fill(reviewer);
      await open.click();
      await runPages.getByText("Page 1", { exact: true }).waitFor();
      const firstKey = await page.evaluate(() => history.state);
      assert.equal(firstKey, null);
      for (let n = 2; n <= 36; n++) {
        await nextPage(runPages).click();
        await runPages.getByText("Page " + n, { exact: true }).waitFor();
      }
      assert.equal(page.url(), base + "/");
      const privateState = await page.evaluate(() => history.state);
      assert.deepEqual(Object.keys(privateState), ["activityPage"]);
      assert.ok(!JSON.stringify(privateState).includes("PRIVATE-TRAIL"));

      // A recent entry remains usable in both directions.
      await page.goBack();
      await runPages.getByText("Page 35", { exact: true }).waitFor();
      await page.goForward();
      await runPages.getByText("Page 36", { exact: true }).waitFor();

      await page.evaluate(() => history.go(-30));
      await runPages.getByText("Page 6", { exact: true }).waitFor();
      await previousPage(runPages).click();
      await runPages.getByText("Page 5", { exact: true }).waitFor();
      await previousPage(runPages).click();
      await runPages.getByText("Page 4", { exact: true }).waitFor();
      await runPages.getByRole("button", { name: "First page" }).click();
      await runPages.getByText("Page 1", { exact: true }).waitFor();

      // Moving onto an evicted entry clears the private navigation chain.
      await page.evaluate(() => history.go(-8));
      await page.waitForFunction(() => history.state === null);
      await runPages.getByText("Page 1", { exact: true }).waitFor();
      await page.goForward();
      await page.waitForFunction(() => history.state === null);
      await runPages.getByText("Page 1", { exact: true }).waitFor();

      await page.getByLabel("Organization ID").fill("other-browser");
      await access.fill(other);
      await open.click();
      await page.getByText("No runs on this page.", { exact: true }).waitFor();
      await page.goBack();
      await page.getByText("No runs on this page.", { exact: true }).waitFor();
      assert.equal(await page.locator("#runs tr").count(), 0);
      assert.equal(await page.getByText("Private trail row", { exact: false }).count(), 0);
      assert.equal(await runDetail.isVisible(), false);
    } finally {
      await page.unroute(pagedActivity);
    }

    // Install and dispatch real project revisions after the standalone paging fixture.
    const projectWorker = await post(prefix + "/workers", { name: "project-worker", workspaces: [workspace] });
    const workerPath = "/v1/workers/" + projectWorker.id;
    async function claimProjectJob() {
      const response = await fetch(base + workerPath + "/claim", {
        method: "POST", headers: {
          authorization: "Bearer " + projectWorker.token, "x-pilsner-project-binding": "1",
        },
      });
      assert.ok(response.ok, await response.clone().text());
      return (await response.json()).job;
    }
    function finishProjectJob(job) {
      return post(workerPath + "/runs/" + job.run_id, {
        lease_token: job.lease_token, status: "succeeded",
      }, projectWorker.token);
    }
    assert.equal(await claimProjectJob(), null);
    const configure = (await post(prefix + "/keys", { scopes: ["configure"] })).token;
    const projectStep = (id, prompt) => ({ id, environment: "fixture", agent: "fixture", prompt });
    async function projectRun(workflow, steps) {
      const version = await post("/api/v1/configurations/install", { projectSlug: project, files: [
        { path: ".paseo/hub.yml", content: "environments:\n  fixture:\n    kind: daemon\n    daemon: project-worker\n    cwd: /fixture/browser\nagents:\n  fixture:\n    provider: fixture\n" },
        { path: ".paseo/workflows/run.yml", content: JSON.stringify({ name: workflow, on: "manual.run", steps }) },
      ] }, configure);
      return post("/api/v1/manual-runs", {
        projectSlug: project, trigger: workflow, expectedVersionId: version.versionId,
        actor: "browser-fixture", deliveryKey: workflow, input: null,
      }, operator);
    }
    const oldWorkflow = "original-workflow";
    const skippedWorkflow = "skipped-workflow";
    const newWorkflow = "renamed-workflow";
    const plainStep = projectStep("step", "PRIVATE-PROJECT-PROMPT");
    const nextStep = projectStep("verify-results", "PRIVATE-NEXT-PROMPT");
    const skippedStep = { ...projectStep("skip-only", "PRIVATE-SKIPPED-PROMPT"), if: "false" };
    const middleStep = {
      ...projectStep("skip-middle", "PRIVATE-MIDDLE-PROMPT"),
      if: "'PRIVATE-CONDITION-LITERAL' == 'other'",
    };
    const oldProjectRun = await projectRun(oldWorkflow, [plainStep]);
    const legacyJob = await claimProjectJob();
    assert.equal(legacyJob?.run_id, oldProjectRun.triggerRunId);
    assert.equal(legacyJob.prompt, plainStep.prompt);
    await finishProjectJob(legacyJob);
    const skippedProjectRun = await projectRun(skippedWorkflow, [skippedStep]);
    assert.equal(skippedProjectRun.workflowStatus, "succeeded");
    assert.equal(await claimProjectJob(), null, "A false conditional single step must not create a worker job");
    const newProjectRun = await projectRun(newWorkflow, [plainStep, middleStep, nextStep]);

    await page.goto(base);
    await page.getByLabel("Organization ID").fill("browser");
    await access.fill(reviewer);
    await open.click();
    const projectFilter = page.getByRole("textbox", { name: "Project", exact: true });
    const projectRows = page.locator("#runs tr");
    const projectRow = workflow =>
      projectRows.filter({ has: page.getByRole("cell", { name: project + " / " + workflow, exact: true }) });
    const oldRow = projectRow(oldWorkflow);
    const skippedRow = projectRow(skippedWorkflow);
    const newRow = projectRow(newWorkflow);
    await oldRow.waitFor();
    await newRow.waitFor();
    assert.equal(await projectRows.count(), 25);
    const privateProjectUrl = page.url();
    await projectFilter.fill(project);
    await projectFilter.press("Tab");
    await page.waitForFunction(() => document.querySelectorAll("#runs tr").length === 3);
    await skippedRow.waitFor();
    assert.equal(page.url(), privateProjectUrl);
    assert.ok(!(await page.locator("#runs").innerText()).includes("project:" + project));

    const detailValue = label => runDetail.getByText(label, { exact: true }).locator("+ dd");
    async function reviewProjectRun(row, workflow, run) {
      const [response] = await Promise.all([
        page.waitForResponse(response => response.url() === base + prefix + "/activity/runs/" + run.triggerRunId),
        row.getByRole("button", { name: "Review run " + workflow + " " + run.triggerRunId }).click(),
      ]);
      assert.ok(response.ok(), await response.text());
      await detailValue("Workflow").getByText(workflow, { exact: true }).waitFor();
      return response.json();
    }
    async function assertPrivateProjectDetail(detail, samples) {
      const visible = await runDetail.innerText() + await page.locator("#runs").innerText();
      const payload = JSON.stringify(detail);
      for (const sample of samples) {
        assert.ok(!payload.includes(sample) && !visible.includes(sample), "Project activity exposed " + sample);
      }
    }
    const legacyDetail = await reviewProjectRun(oldRow, oldWorkflow, oldProjectRun);
    assert.equal(await detailValue("Project").innerText(), project);
    assert.equal(await detailValue("Revision").innerText(), "1");
    assert.equal(await detailValue("Workflow steps").count(), 0);
    assert.ok(!Object.hasOwn(legacyDetail, "sequence"));
    await assertPrivateProjectDetail(legacyDetail, [plainStep.prompt, legacyJob.lease_token]);
    assert.equal(page.url(), privateProjectUrl);
    assert.ok(!JSON.stringify(await page.evaluate(() => history.state)).includes(oldProjectRun.triggerRunId));

    const skippedDetail = await reviewProjectRun(skippedRow, skippedWorkflow, skippedProjectRun);
    assert.equal(await detailValue("Status").innerText(), "succeeded");
    assert.equal(await detailValue("Worker").innerText(), "Unassigned");
    assert.equal(await detailValue("Attempts").innerText(), "0");
    assert.deepEqual(skippedDetail.sequence, {
      active_position: null, steps: [{ id: "skip-only", status: "skipped" }],
    });
    const steps = detailValue("Workflow steps");
    await steps.getByText("1 step", { exact: true }).waitFor();
    await steps.getByText("Skipped", { exact: true }).waitFor();
    assert.deepEqual(await steps.locator("li span").allTextContents(), ["skip-only", "Skipped"]);
    assert.equal(await steps.locator('li[aria-current="step"]').count(), 0);
    await assertPrivateProjectDetail(skippedDetail, [skippedStep.prompt, '"if"', "lease_token"]);

    const originalViewport = page.viewportSize();
    await page.setViewportSize({ width: 1100, height: 900 });
    await reviewProjectRun(newRow, newWorkflow, newProjectRun);
    await steps.getByText("Step 1 of 3", { exact: true }).waitFor();
    assert.deepEqual(await steps.locator("li span").allTextContents(),
      ["step", "Active", "skip-middle", "Waiting", "verify-results", "Waiting"]);
    const firstJob = await claimProjectJob();
    assert.equal(firstJob?.prompt, plainStep.prompt);
    await finishProjectJob(firstJob);
    const closeRun = runDetail.getByRole("button", { name: "Close", exact: true });
    await closeRun.click();
    const mixedDetail = await reviewProjectRun(newRow, newWorkflow, newProjectRun);
    await steps.getByText("Step 3 of 3", { exact: true }).waitFor();
    assert.deepEqual(await steps.locator("li span").allTextContents(),
      ["step", "Succeeded", "skip-middle", "Skipped", "verify-results", "Active"]);
    assert.equal(await steps.locator('li[aria-current="step"] span').first().textContent(), "verify-results");
    await assertPrivateProjectDetail(mixedDetail,
      [plainStep.prompt, middleStep.prompt, "PRIVATE-CONDITION-LITERAL", nextStep.prompt, firstJob.lease_token]);
    const nextJob = await claimProjectJob();
    assert.equal(nextJob?.prompt, nextStep.prompt);
    assert.equal(await projectRows.count(), 3);
    await page.setViewportSize({ width: 390, height: 844 });
    assert.equal(await steps.isVisible(), true);
    const stepBox = await steps.boundingBox();
    assert.ok(stepBox && stepBox.x >= 0 && stepBox.x + stepBox.width <= 390);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    await page.setViewportSize(originalViewport);

    await finishProjectJob(nextJob);
    assert.equal(await claimProjectJob(), null);
    await closeRun.click();
    await reviewProjectRun(newRow, newWorkflow, newProjectRun);
    assert.equal(await detailValue("Status").innerText(), "succeeded");
    await steps.getByText("3 steps", { exact: true }).waitFor();
    assert.deepEqual(await steps.locator("li span").allTextContents(),
      ["step", "Succeeded", "skip-middle", "Skipped", "verify-results", "Succeeded"]);

    // A credential change clears both the old detail and the private filter.
    await page.getByLabel("Organization ID").fill("other-browser");
    await access.fill(other);
    await open.click();
    await runDetail.waitFor({ state: "hidden" });
    await page.getByText("No runs on this page.", { exact: true }).waitFor();
    assert.equal(await projectFilter.inputValue(), "");
    assert.equal(await projectRows.count(), 0);
    assert.equal(await page.evaluate(() => history.state), null);
    assert.equal(page.url(), privateProjectUrl);

  } finally {
    await browser.close();
  }
}

const lines = createInterface({ input: hub.stderr });
const closed = once(hub, "close");
try {
  // Cold SQLite initialization on a busy runner can exceed a UI action deadline.
  const startup = AbortSignal.timeout(30_000);
  const [message] = await Promise.race([
    once(lines, "line", { signal: startup }).catch((error) => {
      if (!startup.aborted) throw error;
      throw new Error("Hub did not report a loopback listener within 30 seconds", { cause: error });
    }),
    closed.then(([code, signal]) => {
      throw new Error("Hub exited before listening: " + (signal ?? code));
    }),
  ]);
  const address = message.match(/^Pilsner Hub listening on (127\.0\.0\.1:\d+)$/)?.[1];
  assert.ok(address, message);
  await exercise("http://" + address);
  console.log("Hub event, reply, schedule, project and activity history browser journeys passed");
} finally {
  lines.close();
  if (hub.exitCode === null && hub.signalCode === null) {
    hub.kill();
    const force = setTimeout(() => hub.kill("SIGKILL"), 5000);
    try {
      await closed;
    } finally {
      clearTimeout(force);
    }
  }
  await rm(temp, { recursive: true, force: true });
}
