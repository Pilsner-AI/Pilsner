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
  console.log("Hub unmatched event browser journey passed");
} finally {
  lines.close();
  if (hub.exitCode === null && hub.signalCode === null) {
    hub.kill();
    await once(hub, "close", { signal: AbortSignal.timeout(5000) }).catch(() => hub.kill("SIGKILL"));
  }
  await rm(temp, { recursive: true, force: true });
}
