import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

const { chromium } = createRequire(import.meta.url)(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const [binary, executablePath] = process.argv.slice(2);
const state = await mkdtemp(join(tmpdir(), "hub-agent-browser-"));
const admin = "synthetic-agent-browser-bootstrap-token";
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("PILSNER_HUB_")));
const hub = spawn(binary, ["--bind", "127.0.0.1:0", "--database", join(state, "hub.sqlite")], {
  env: { ...env, PILSNER_HUB_BOOTSTRAP_TOKEN: admin }, stdio: ["ignore", "ignore", "pipe"],
});
try {
  const lines = createInterface({input: hub.stderr});
  const [line] = await once(lines, "line", {signal: AbortSignal.timeout(20_000)});
  assert.match(line, /^Pilsner Hub listening on 127\.0\.0\.1:/);
  const origin = "http://" + line.split(" ").at(-1);
  const prefix = "/v1/organizations/demo";
  async function call(path, body, token = admin, method = "POST") {
    const response = await fetch(origin + path, {method,
      headers: {authorization: "Bearer " + token, "content-type": "application/json"}, body: JSON.stringify(body)});
    assert.ok(response.ok, await response.clone().text());
    const data = await response.text();
    return data ? JSON.parse(data) : null;
  }
  await call("/v1/organizations", {id:"demo", title:"Fixture"});
  const worker = await call(prefix + "/workers", {name:"catalog", workspaces:["fixture", "other"]});
  await call("/v1/workers/" + worker.id + "/launch-catalog", [
    {workspace:"fixture",providers:[{id:"codex", modes:["review"], models:{"fixture-model":["deep"]}, default_model:"fixture-model"}]},
    {workspace:"other",providers:[{id:"fixture", modes:[], models:{"other-model":[]}}]},
  ], worker.token);
  const browser = await chromium.launch({executablePath,args:["--no-sandbox","--disable-crash-reporter"]});
  try {
    const page = await browser.newPage({ viewport: {width:390, height:844} });
    page.setDefaultTimeout(8000);
    const errors = [];
    page.on("pageerror", error => errors.push(error.message));
    await page.goto(origin);
    await page.getByLabel("Organization ID").fill("demo");
    await page.getByLabel("Access key").fill(admin);
    await page.getByRole("button", {name:"Open organization"}).click();
    const editor = page.getByLabel("YAML", {exact:true});
    const draft = `name: review
on: # Keep this comment
  manual.run: {}
run:
  target: {workspace: fixture}
  agent: {provider: codex, model: old-model}
  prompt: Keep this prompt as well.
`;
    await editor.fill(draft);
    await page.getByText("Agent choices", {exact:true}).click();
    await page.getByText("Choices for fixture.", {exact:true}).waitFor();
    assert.equal(await page.getByLabel("Model", {exact:true}).inputValue(), "old-model");
    assert.equal(await page.getByRole("button", {name:"Apply agent choices to draft"}).isDisabled(), true);
    assert.equal(await editor.inputValue(), draft);
    await page.getByLabel("Model", {exact:true}).selectOption("fixture-model");
    await page.getByLabel("Mode", {exact:true}).selectOption("review");
    await page.getByLabel("Thinking", {exact:true}).selectOption("deep");
    await page.getByRole("button", {name:"Apply agent choices to draft"}).click();
    await page.getByText("Agent choices added to the draft. Save when ready.").waitFor();
    const amended = await editor.inputValue();
    assert.match(amended, /on: # Keep this comment/);
    assert.match(amended, /prompt: Keep this prompt as well\./);
    assert.match(amended, /thinkingOptionId: deep/);
    await page.getByRole("button", {name:"Save trigger", exact:true}).click();
    await page.getByText("Saved revision 1.").waitFor();
    await editor.fill(amended.replace("workspace: fixture", "workspace: other"));
    await page.getByText("Choices for other.", {exact:true}).waitFor();
    assert.equal(await page.getByLabel("Provider", {exact:true}).inputValue(), "codex");
    assert.equal(await page.getByRole("button", {name:"Apply agent choices to draft"}).isDisabled(), true);
    await editor.fill(amended.replace("workspace: fixture", "workspace: offline"));
    await page.getByText("No connected worker for offline. Current settings are kept.").waitFor();
    assert.equal(await page.getByLabel("Thinking", {exact:true}).inputValue(), "deep");
    assert.equal(await page.getByRole("button", {name:"Apply agent choices to draft"}).isVisible(), false);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    assert.deepEqual(errors, []);
  } finally { await browser.close(); }
  console.log("PASS: connected agent choices, explicit draft apply, offline preservation, and mobile fit");
} finally {
  if (hub.exitCode === null) {
    hub.kill("SIGTERM");
    await once(hub, "exit", {signal: AbortSignal.timeout(10_000)});
  }
  await rm(state,{recursive:true,force:true});
}
