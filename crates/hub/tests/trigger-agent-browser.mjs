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
    for (const width of [390, 1440]) {
      const form = await browser.newPage({ viewport: {width, height: 900} });
      form.setDefaultTimeout(8000);
      const slug = "form-" + width;
      await form.goto(origin);
      await form.getByLabel("Organization ID").fill("demo");
      await form.getByLabel("Access key").fill(admin);
      await form.getByRole("button", {name:"Open organization"}).click();
      await form.getByText("Organization open.", {exact:true}).waitFor();
      await form.getByLabel("Existing triggers", {exact:false}).selectOption("");
      await form.getByLabel("Trigger name").fill(slug);
      await form.getByLabel("YAML", {exact:true}).fill(`name: ${slug}
on:
  manual.run: {}
run:
  target: {workspace: fixture}
  agent: {provider: codex}
  prompt: Existing draft prompt
`);
      await form.getByRole("button", {name:"Form",exact:true}).click();
      await form.getByLabel("Event", {exact:true}).selectOption("github.issue_created");
      assert.equal(await form.getByLabel("Audience", {exact:true}).inputValue(), "everyone");
      await form.getByRole("textbox", {name:"Connection", exact:true}).fill("github");
      for (const provider of ["Slack", "Discord"]) {
        const optIn = form.getByLabel("Grant " + provider + " access", {exact:true});
        assert.equal(await optIn.isChecked(), false);
        await optIn.check();
        const read = form.getByLabel("Read " + provider + " messages", {exact:true});
        const post = form.getByLabel("Post " + provider + " messages", {exact:true});
        assert.equal(await read.isChecked(), false);
        assert.equal(await post.isChecked(), false);
        await optIn.uncheck();
        assert.equal(await read.isVisible(), false);
      }
      await form.getByLabel("Repository", {exact:true}).fill("demo/fixture");
      await form.getByLabel("Agent model").fill("unavailable");
      await form.getByRole("button", {name:"Save trigger",exact:true}).click();
      await form.getByText("run.agent.model: Model is unavailable", {exact:false}).waitFor().catch(async error => {
        throw new Error(await form.locator("#editor-status").textContent(), {cause:error});
      });
      await form.getByLabel("Agent model").fill("fixture-model");
      await form.getByLabel("Audience", {exact:true}).selectOption("specific");
      await form.getByLabel("GitHub logins").fill("alice, bob");
      await form.getByLabel("Agent prompt").fill("Check the fixture from Form.");
      await form.getByRole("button", {name:"Save trigger",exact:true}).click();
      await form.getByText("Saved revision 1.").waitFor();
      const saved = await call(prefix + "/triggers", undefined, admin, "GET");
      const authored = saved.find(item => item.name === slug).authored;
      assert.match(authored, /from_users:\s*- alice\s*- bob/);
      assert.match(authored, /repo: demo\/fixture/);
      assert.match(authored, /prompt: Check the fixture from Form\./);
      assert.equal(await form.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
      await form.getByLabel("Event", {exact:true}).selectOption("linear.comment_created");
      await form.getByText("Everyone matches no users", {exact:false}).waitFor();
      await form.getByLabel("Audience", {exact:true}).selectOption("specific");
      await form.getByLabel("User IDs", {exact:true}).fill("not-a-uuid");
      await form.getByRole("button", {name:"Validate",exact:true}).click();
      await form.getByText("Enter one or more Linear user UUIDs.").waitFor();
      await form.getByLabel("User IDs", {exact:true}).fill("11111111-1111-4111-8111-111111111111");
      await form.getByRole("button", {name:"Validate",exact:true}).click();
      await form.getByText("The trigger is valid.").waitFor();
      await form.getByRole("button", {name:"YAML",exact:true}).click();
      assert.match(await form.getByLabel("YAML", {exact:true}).inputValue(), /11111111-1111-4111-8111-111111111111/);
      await form.close();
    }
  } finally { await browser.close(); }
  console.log("PASS: connected agent choices, explicit draft apply, offline preservation, and mobile fit");
} finally {
  if (hub.exitCode === null) {
    hub.kill("SIGTERM");
    await once(hub, "exit", {signal: AbortSignal.timeout(10_000)});
  }
  await rm(state,{recursive:true,force:true});
}
