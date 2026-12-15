import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { createRequire } from "node:module";

const { chromium } = createRequire(import.meta.url)(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const [binary, executablePath] = process.argv.slice(2);
const temp = await mkdtemp(join(tmpdir(), "hub-events-"));
const admin = "synthetic-browser-bootstrap-token";
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("PILSNER_HUB_")));
const hub = spawn(binary, ["--bind", "127.0.0.1:0", "--database", join(temp, "hub.sqlite")], {
  env: { ...env, PILSNER_HUB_BOOTSTRAP_TOKEN: admin },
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
  console.log("Hub unmatched event and schedule preset browser journeys passed");
} finally {
  lines.close();
  if (hub.exitCode === null && hub.signalCode === null) {
    hub.kill();
    await once(hub, "close", { signal: AbortSignal.timeout(5000) }).catch(() => hub.kill("SIGKILL"));
  }
  await rm(temp, { recursive: true, force: true });
}
