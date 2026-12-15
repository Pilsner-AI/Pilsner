import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createHmac } from "node:crypto";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { createRequire } from "node:module";

const { chromium } = createRequire(import.meta.url)(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const [binary, executablePath] = process.argv.slice(2);
const temp = await mkdtemp(join(tmpdir(), "hub-events-"));
const admin = "synthetic-browser-bootstrap-token";
const signing = "synthetic-browser-github-signing-key";
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("PILSNER_HUB_")));
const hub = spawn(binary, ["--bind", "127.0.0.1:0", "--database", join(temp, "hub.sqlite")], {
  env: { ...env, PILSNER_HUB_BOOTSTRAP_TOKEN: admin,
    PILSNER_HUB_GITHUB_ORG: "browser", PILSNER_HUB_GITHUB_SECRET: signing },
  stdio: ["ignore", "ignore", "pipe"],
});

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
  const reviewer = (await post(prefix + "/keys", { scopes: ["activity"] })).token;
  const operator = (await post(prefix + "/keys", { scopes: ["activity", "dispatch"] })).token;
  const { receipt_id: receipt } = await post(prefix + "/events", {
    delivery_key: "browser-1",
    event: { source: "github.issue_created", body: "PRIVATE-EVENT-BODY" },
  }, operator);

  const browser = await chromium.launch({ executablePath, args: ["--no-sandbox", "--disable-crash-reporter"] });
  try {
    const page = await browser.newPage({ viewport: { width: 420, height: 900 } });
    page.setDefaultTimeout(5000);
    await page.goto(base);
    await page.getByLabel("Organization ID").fill("browser");
    const access = page.getByLabel("Access key");
    const open = page.getByRole("button", { name: "Open organization" });
    const review = page.getByRole("button", { name: "Review github.issue_created receipt " + receipt });
    const dispatch = page.getByRole("button", { name: "Dispatch again" });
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
    await dispatch.click();
    await page.getByText("No current trigger can queue this event.", { exact: false }).waitFor();
    await post(prefix + "/triggers/route", `name: route
on:
  github.issue_created:
    filters: { from_users: ["*"] }
run:
  target: { workspace: fixture }
  agent: { provider: fixture }
  prompt: Review fixture.
`, admin, "PUT");
    await dispatch.click();
    await page.getByText("Runs recorded: 1.", { exact: false }).waitFor();
    await dispatch.waitFor({ state: "hidden" });
    await page.locator("#runs tr").waitFor();
    assert.equal(await page.locator("#runs tr").count(), 1);
    const reviewed = page.getByRole("button", { name: "Review replay github.issue_created receipt " + receipt });
    await reviewed.waitFor();
    await page.getByRole("button", { name: "Close", exact: true }).click();
    assert.equal(await reviewed.evaluate(el => el === document.activeElement), true);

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
    const worker = await post(prefix + "/workers", { name: "synthetic-worker", workspaces: ["reply-fixture"] });
    const { job } = await post("/v1/workers/" + worker.id + "/claim", {}, worker.token);
    assert.equal(job.prompt, "PRIVATE-REPLY-PROMPT");
    await post("/v1/workers/" + worker.id + "/runs/" + job.run_id, {
      lease_token: job.lease_token, status: "failed", output: { error: "PRIVATE-REPLY-ERROR" },
    }, worker.token);
    const [summaryResponse] = await Promise.all([
      page.waitForResponse(response => {
        const url = new URL(response.url());
        return url.pathname === prefix + "/activity" && url.searchParams.get("summary") === "true";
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
    assert.equal(await replyRow.getByRole("button").count(), 0);
    await page.setViewportSize({ width: 1100, height: 900 });
    await page.getByRole("columnheader", { name: "Completion reply" }).waitFor();
    await page.setViewportSize({ width: 420, height: 900 });

    await access.fill(admin);
    await open.click();
    await page.getByText("Organization open.", { exact: true }).waitFor();
    const editor = page.getByLabel("YAML", { exact: true });
    const choosePreset = page.getByLabel("Repeat");
    const zone = page.getByLabel("Time zone");
    const insert = page.getByRole("button", { name: "Add schedule to draft" });
    const draft = (await editor.inputValue()).replace("on:\n", "on: # Preserve this comment\n");
    await editor.fill(draft);
    await choosePreset.selectOption("weekly");
    await page.getByLabel("Day of the week").selectOption("friday");
    await zone.fill("Invalid/Zone");
    await preview.click();
    await page.getByText("Enter a valid IANA time zone", { exact: false }).waitFor();
    assert.equal(await editor.inputValue(), draft);
    await zone.fill("America/New_York");
    await preview.click();
    await page.getByRole("heading", { name: "Next occurrences in America/New_York" }).waitFor();
    const next = await page.locator("#schedule-occurrences time").evaluateAll(items =>
      items.map(item => ({ local: item.textContent, utc: item.dateTime })));
    assert.equal(next.length, 3);
    for (let i = 0; i < next.length; i++) {
      assert.match(next[i].local, / 09:00:00-0[45]:00 /);
      assert.equal(new Date(next[i].utc).getUTCDay(), 5);
      if (i) assert.ok(next[i].utc > next[i - 1].utc);
    }
    const fragment = await page.locator("#schedule-fragment").textContent();
    assert.match(fragment, /FREQ=WEEKLY;BYDAY=FR/);
    assert.equal(await editor.inputValue(), draft);
    await insert.click();
    const inserted = await editor.inputValue();
    assert.equal(inserted.replace(fragment, ""), draft);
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
    const advanced = inserted.replace("FREQ=WEEKLY;BYDAY=FR", "FREQ=MONTHLY;BYDAY=-1FR");
    await editor.fill(advanced);
    await page.getByText("Schedule presets", { exact: true }).click();
    await choosePreset.selectOption("weekdays");
    await preview.click();
    await page.getByText("Existing schedules are kept.", { exact: false }).waitFor();
    assert.equal(await insert.isVisible(), false);
    assert.equal(await editor.inputValue(), advanced);
  } finally {
    await browser.close();
  }
}

const lines = createInterface({ input: hub.stderr });
try {
  const [message] = await once(lines, "line", { signal: AbortSignal.timeout(5000) });
  const address = message.match(/^Pilsner Hub listening on (127\.0\.0\.1:\d+)$/)?.[1];
  assert.ok(address, message);
  await exercise("http://" + address);
  console.log("Hub unmatched event, completion reply and schedule preset browser journeys passed");
} finally {
  lines.close();
  if (hub.exitCode === null && hub.signalCode === null) {
    hub.kill();
    await once(hub, "close", { signal: AbortSignal.timeout(5000) }).catch(() => hub.kill("SIGKILL"));
  }
  await rm(temp, { recursive: true, force: true });
}
