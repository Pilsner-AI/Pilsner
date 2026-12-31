import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHmac } from "node:crypto";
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
const telegramSecret = "synthetic-telegram-browser-secret";
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("PILSNER_HUB_")));
const hub = spawn(binary, ["--bind", "127.0.0.1:0", "--database", join(state, "hub.sqlite")], {
  env: { ...env, PILSNER_HUB_BOOTSTRAP_TOKEN: admin,
    PILSNER_HUB_TELEGRAM_ORG: "demo", PILSNER_HUB_TELEGRAM_SECRET_TOKEN: telegramSecret,
    PILSNER_HUB_TELEGRAM_BOT_ID: "701", PILSNER_HUB_TELEGRAM_CONNECTION: "telegram-inbox",
    PILSNER_HUB_WHATSAPP_ORG: "demo", PILSNER_HUB_WHATSAPP_APP_SECRET: "synthetic-whatsapp-browser-secret",
    PILSNER_HUB_WHATSAPP_PHONE_NUMBER_ID: "15550100000", PILSNER_HUB_WHATSAPP_VERIFY_TOKEN: "synthetic-whatsapp-browser-verify",
    PILSNER_HUB_WHATSAPP_CONNECTION: "whatsapp-inbox",
    PILSNER_HUB_SIGNAL_ORG: "demo", PILSNER_HUB_SIGNAL_SIGNING_SECRET: "synthetic-signal-browser-secret",
    PILSNER_HUB_SIGNAL_ACCOUNT_ID: "b1111111-1111-4111-8111-111111111111", PILSNER_HUB_SIGNAL_CONNECTION: "signal-inbox",
  }, stdio: ["ignore", "ignore", "pipe"],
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
      await form.locator("#trigger-editor").getByLabel("Trigger name", { exact: true }).fill(slug);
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
    for (const width of [390, 1440]) {
      const messages = await browser.newPage({viewport:{width, height:900}});
      messages.setDefaultTimeout(8000);
      const reported = [];
      messages.on("pageerror", error => reported.push(error.message));
      await messages.goto(origin);
      const input = (name) => messages.getByLabel(name, {exact:true});
      const button = (name) => messages.getByRole("button", {name, exact:true});
      await input("Organization ID").fill("demo");
      await input("Access key").fill(admin);
      await button("Open organization").click();
      await messages.getByText("Organization open.", {exact:true}).waitFor();
      await messages.getByText("To run an agent from a Telegram", {exact:false}).waitFor();
      const providers = [
        ["telegram", "Telegram", "Telegram user IDs", "*", width === 390 ? "777" : "778", /positive numeric Telegram user IDs/],
        ["whatsapp", "WhatsApp", "WhatsApp sender numbers", "+15550100111", "15550100111", /using digits only/],
        ["signal", "Signal", "Signal account UUIDs", "A1111111-1111-4111-8111-111111111111",
          "a1111111-1111-4111-8111-111111111111", /lowercase Signal account UUIDs/],
      ];
      for (const [source, provider, ids, invalid, valid, error] of providers) {
        const slug = source + "-" + width;
        await messages.getByLabel("Existing triggers").selectOption("");
        await input("Trigger name").fill(slug);
        await button("Form").click();
        await input("Target workspace").fill("fixture");
        await input("Agent prompt").fill("Check this request: ${{ pilsner.prompt }}");
        await input("Continuation").selectOption("key");
        await input("Continuation key").fill("old-key");
        await input("Event").selectOption({label: provider + " direct message"});
        await messages.getByText("Only direct", {exact:false}).waitFor();
        const connection = input(provider + " connection slug"), senders = input(ids);
        const contains = input("Command text contains (optional)");
        await connection.waitFor();
        assert.equal(await connection.getAttribute("aria-required"), "true");
        assert.equal(await senders.getAttribute("aria-required"), "true");
        assert.equal(await input("Audience").isVisible(), false);
        assert.equal(await input("Repository").isVisible(), false);
        assert.equal(await messages.getByRole("group", {name:"Integration access"}).isVisible(), false);
        assert.equal(await input("Continuation").inputValue(), "new");
        assert.equal(await messages.locator("#form-key-option").isDisabled(), true);
        assert.equal(await connection.inputValue(), source + "-inbox");
        await connection.fill("");
        await button("Validate").click();
        await messages.getByText("Enter the configured connection slug for this service.").waitFor();
        await connection.fill(source + "-inbox");
        await senders.fill(invalid);
        await button("Validate").click();
        await messages.getByText(error).waitFor();
        await senders.fill(valid);
        await contains.fill("check");
        await input("Continuation").selectOption({label:"Continue for the same sender"});
        await button("Save trigger").click();
        await messages.getByText("Saved revision 1.", {exact:true}).waitFor();
        await messages.waitForFunction(slug => document.getElementById("trigger-list").value === slug, slug);
        await messages.getByLabel("Existing triggers").selectOption("");
        await messages.getByLabel("Existing triggers").selectOption(slug);
        await button("Form").click();
        assert.equal(await senders.inputValue(), valid);
        assert.equal(await connection.inputValue(), source + "-inbox");
        assert.equal(await contains.inputValue(), "check");
        assert.equal(await input("Continuation").inputValue(), "conversation");
        assert.equal(await messages.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);

        await connection.fill("other-connection");
        assert.equal(await senders.inputValue(), "");
        assert.equal(await contains.inputValue(), "");
        await connection.fill(source + "-inbox");
        await senders.fill(valid);
        await contains.fill("stale");
        await input("Event").selectOption(source === "signal" ? "telegram.message" : "signal.message");
        await input("Event").selectOption(source + ".message");
        assert.equal(await connection.inputValue(), source + "-inbox");
        assert.equal(await senders.inputValue(), "");
        assert.equal(await contains.inputValue(), "");
        assert.equal(await input("Continuation").inputValue(), "new");
        assert.deepEqual(reported, []);
      }
      if (width === 1440) {
        for (const [update_id, sender] of [[117, 777], [118, 999]]) {
          const delivered = await fetch(origin + "/integrations/telegram/events", {
            method: "POST",
            headers: {"content-type":"application/json", "X-Telegram-Bot-Api-Secret-Token":telegramSecret},
            body: JSON.stringify({update_id, message:{message_id:update_id, date:Math.floor(Date.now()/1000),
              from:{id:sender,is_bot:false}, chat:{id:sender,type:"private"}, text:"/pilsner check"}}),
          });
          assert.ok(delivered.ok, await delivered.text());
        }
        const activity = messages.locator("section.panel").filter({has: messages.getByRole("heading", {name:"Activity", exact:true})});
        await activity.locator("#activity-provider summary").click();
        const sources = activity.getByRole("group", {name:"Activity sources"});
        await sources.getByRole("checkbox", {name:"WhatsApp"}).check();
        await activity.getByText("No unmatched events on this page.").waitFor();
        await sources.getByRole("checkbox", {name:"Telegram"}).check();
        await messages.locator("#runs").getByText("telegram.message", {exact:true}).waitFor();
        await messages.locator("#unmatched").getByText("telegram.message", {exact:true}).waitFor();
        await input("Search activity").fill("signal.message");
        await button("Search").click();
        await activity.getByText("No unmatched events on this page.").waitFor();
        await input("Search activity").fill("telegram.message");
        await button("Search").click();
        await messages.locator("#unmatched").getByText("telegram.message", {exact:true}).waitFor();
        await activity.getByRole("button", {name:/Review telegram.message receipt/}).click();
        await messages.getByRole("heading", {name:"Event details", exact:true}).waitFor();
        assert.equal(await messages.locator("#event-connection").textContent(), "telegram-inbox");
        assert.equal(await messages.locator("#replay-event").isVisible(), false);
      }
      await input("Organization ID").fill("different-org");
      assert.equal(await input("YAML").inputValue().then(value => value.includes("signal-inbox")), false);
      assert.equal(await messages.locator("#form-users").inputValue(), "");
      assert.equal(await messages.getByLabel("Existing triggers").locator("option").count(), 1);
      await messages.close();
    }
    for (const [width, signal] of [[390, "daily"], [1440, "manual"], [390, "telegram.message"], [1440, "signal.message"], [390, "whatsapp.message"]]) {
      const research = await browser.newPage({viewport:{width, height:900}});
      research.setDefaultTimeout(8000);
      const service = signal.split(".")[0], direct = signal.endsWith(".message");
      const name = "research-" + service + "-" + width;
      const sender = {telegram:"777",whatsapp:"15550100111",signal:"a1111111-1111-4111-8111-111111111111"}[service];
      const schedule = "sch_" + "a".repeat(32), host = "srv_" + "b".repeat(32);
      const writes = [];
      research.on("request", request => {
        if (request.method() === "PUT") writes.push({
          path: new URL(request.url()).pathname, revision: request.headers()["if-match"], body: request.postDataJSON(),
        });
      });
      await research.goto(origin);
      await research.getByLabel("Organization ID").fill("demo");
      await research.getByLabel("Access key").fill(admin);
      await research.getByRole("button", {name:"Open organization"}).click();
      await research.getByText("Organization open.", {exact:true}).waitFor();
      const agent = research.getByLabel("YAML", {exact:true});
      const agentDraft = (await agent.inputValue()) + "\n# unrelated unsaved agent edit\n";
      await agent.fill(agentDraft);
      await research.getByText("New Research trigger", {exact:true}).click();
      const input = (name) => research.getByLabel(name, {exact:true});
      await input("Research trigger slug").fill(name);
      await input("Research workspace ID").fill("fixture");
      await input("Hub worker ID").fill(worker.id);
      await input("Research schedule ID").fill("invalid");
      await input("Research experiment ID").fill("experiment-fixture");
      await input("Research target host ID").fill(host);
      await input("Hub signal").selectOption(signal);
      const notify = input("Research dispatch notification connection (optional)");
      if (signal === "manual") await notify.fill("workflow-receiver");
      if (direct) {
        assert.equal(await input("Research connection slug").inputValue(), service + "-inbox");
        await input("Authorized sender IDs").fill(sender);
      }
      if (signal === "daily") {
        await input("Daily local time").fill("09:15");
        await input("Daily time zone").fill("America/New_York");
      }
      const review = research.getByRole("button", {name:"Review Research trigger"});
      const publish = research.getByRole("button", {name:"Publish Research trigger"});
      await review.click();
      await research.getByText("Enter the exact saved Research schedule ID.").waitFor();
      assert.equal(await publish.isVisible(), false);
      await input("Research schedule ID").fill(schedule);
      await review.click();
      const heading = research.getByRole("heading", {name:"Review Research trigger"});
      await heading.waitFor();
      assert.equal(await heading.evaluate(element => document.activeElement === element), true);
      assert.equal(writes.length, 0);
      const facts = research.locator("#experiment-trigger-facts");
      if (signal === "manual") {
        await facts.getByText("workflow-receiver", {exact:true}).waitFor();
        await notify.fill("changed-receiver");
        assert.equal(await publish.isVisible(), false);
        await notify.fill("workflow-receiver");
        await review.click();
        await heading.waitFor();
      }
      if (direct) {
        await facts.getByText("/pilsner research " + name + " 1", {exact:true}).waitFor();
        await facts.getByText(sender, {exact:true}).waitFor();
        await input("Research connection slug").fill("other");
        assert.equal(await publish.isVisible(), false);
        assert.equal(await input("Authorized sender IDs").inputValue(), "");
        await input("Research connection slug").fill(service + "-inbox");
        await input("Authorized sender IDs").fill(sender);
        await review.click();
        await heading.waitFor();
      }
      for (const value of ["demo", name, "fixture", worker.id, schedule, "experiment-fixture", host]) {
        await facts.getByText(value, {exact:true}).waitFor();
      }
      assert.equal(await research.getByRole("list", {name:"Next Hub signals"}).isVisible(), signal === "daily");
      assert.equal(await research.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
      await input("Research experiment ID").fill("changed-experiment");
      assert.equal(await publish.isVisible(), false);
      await input("Research experiment ID").fill("experiment-fixture");
      await review.click();
      await publish.click();
      await research.getByText("Research trigger published as revision 1.", {exact:true}).waitFor();
      assert.equal(writes.length, 1);
      assert.equal(writes[0].path, prefix + "/triggers/" + name);
      assert.equal(writes[0].revision, "0");
      assert.deepEqual(writes[0].body.run, { target: {workspace:"fixture"}, experiment_schedule: {
        worker:worker.id, schedule_id:schedule, experiment_id:"experiment-fixture", target_host_id:host,
      }, ...(signal === "manual" && {notify:"workflow-receiver"}) });
      if (direct) {
        assert.deepEqual(writes[0].body.on, {[signal]:{connection:service + "-inbox",filters:{from_users:[sender]}}});
      } else {
        assert.equal(Object.keys(writes[0].body.on).join(), signal === "daily" ? "schedule.tick" : "manual.run");
      }
      if (signal === "daily") assert.equal(writes[0].body.on["schedule.tick"].recurrence.timezone, "America/New_York");
      assert.equal(await agent.inputValue(), agentDraft);
      const saved = await call(prefix + "/triggers", undefined, admin, "GET");
      const record = saved.find(item => item.name === name);
      assert.equal(record.version, 1);
      assert.deepEqual(JSON.parse(record.authored), writes[0].body);
      if (signal === "manual") {
        await research.getByLabel("Existing triggers").selectOption(name);
        const button = (name) => research.getByRole("button", {name, exact:true});
        await button("Review measurement request").click();
        await research.getByRole("heading", {name:"Queue one measurement?"}).waitFor();
        assert.match(await research.locator("#research-run-scope").textContent(), /Dispatch notification connection: workflow-receiver/);
        await button("Cancel request").click();
        await button("Review Swarm transfer").click();
        await research.getByRole("heading", {name:"Reserve one Swarm measurement?"}).waitFor();
        assert.match(await research.locator("#research-run-scope").textContent(), /Dispatch notification connection: workflow-receiver/);
        await button("Cancel request").click();
        assert.equal(await button("Copy Swarm transfer").isVisible(), false);
        await button("Review Swarm transfer").click();
        const reserved = research.waitForResponse(r => r.url().endsWith("/swarm-offer") && r.status() === 201);
        await button("Create Swarm transfer").click();
        const {offer} = await (await reserved).json();
        await research.evaluate(() => Object.defineProperty(navigator, "clipboard",
          {configurable:true,value:{writeText:async () => { throw new Error("clipboard unavailable"); }}}));
        await button("Copy Swarm transfer").click();
        const fallback = input("Transfer code");
        await fallback.waitFor();
        const code = await fallback.inputValue();
        const marker = "pilsner-swarm-research-v1:";
        assert.ok(code.startsWith(marker));
        assert.deepEqual(JSON.parse(code.slice(marker.length)), {
          hubOrigin:origin,runId:offer.run_id,workspaceId:"fixture",workerId:worker.id,
          scheduleId:schedule,trigger:name,revision:1,expiresMs:offer.expires_ms,
          experimentId:"experiment-fixture",hostId:host,
        });
        assert.ok(!code.includes(admin) && !code.includes(worker.token));
        await button("Cancel unused transfer").click();
        await research.getByText("Unused Swarm transfer canceled.", {exact:true}).waitFor();
        assert.equal(await fallback.inputValue(), "");
        assert.equal(await button("Copy Swarm transfer").isVisible(), false);
        const canceled = await fetch(origin + "/v1/workers/" + worker.id + "/runs/" + offer.run_id + "/claim-swarm", {
          method:"POST", headers:{"content-type":"application/json",authorization:"Bearer " + worker.token},
          body:JSON.stringify({offer,attempt_id:"swarmattempt_" + "e".repeat(32)}),
        });
        assert.equal(canceled.status,409);
      }
      if (direct) {
        const firstTimestamp = Date.now() - 1000;
        const issue = async (id, command) => {
          const text = "/pilsner research " + command;
          if (service === "signal") {
            const timestamp = firstTimestamp + id;
            const account = "+15550100000";
            const bridge = spawn(binary, ["--signal-bridge"], {env: {
              ...env, PILSNER_HUB_SIGNAL_SIGNING_SECRET:"synthetic-signal-browser-secret",
              PILSNER_HUB_SIGNAL_ACCOUNT_ID:"b1111111-1111-4111-8111-111111111111",
              PILSNER_HUB_SIGNAL_BRIDGE_URL:origin + "/integrations/signal/events",
              PILSNER_HUB_SIGNAL_BRIDGE_ACCOUNT:account,
            },stdio:["pipe","ignore","pipe"]});
            const exited = once(bridge, "exit", {signal:AbortSignal.timeout(10_000)});
            const logs = [];
            bridge.stderr.on("data", chunk => logs.push(chunk.toString()));
            bridge.stdin.end(JSON.stringify({jsonrpc:"2.0",method:"receive",params:{account,
              envelope:{sourceUuid:sender,sourceName:"Private fixture name",timestamp,
                dataMessage:{timestamp,message:text}}}}) + "\n");
            assert.equal((await exited)[0], 0);
            assert.deepEqual(logs, []);
            return;
          }
          if (service === "whatsapp") {
            const body = JSON.stringify({object:"whatsapp_business_account",entry:[{changes:[{field:"messages",value:{
              metadata:{phone_number_id:"15550100000"},messaging_product:"whatsapp",
              messages:[{from:sender,id:"wamid." + id,timestamp:String(Math.floor(firstTimestamp / 1000)),type:"text",text:{body:text}}],
            }}]}]});
            const signature = createHmac("sha256","synthetic-whatsapp-browser-secret").update(body).digest("hex");
            const received = await fetch(origin + "/integrations/whatsapp/events", {method:"POST",body,
              headers:{"X-Hub-Signature-256":"sha256=" + signature,"content-type":"application/json"}});
            assert.equal(received.status, 200);
            return;
          }
          const received = await fetch(origin + "/integrations/telegram/events", {method:"POST",
            headers:{"X-Telegram-Bot-Api-Secret-Token":telegramSecret,"content-type":"application/json"},
            body:JSON.stringify({update_id:id,message:{message_id:id,date:Math.floor(Date.now()/1000),
              from:{id:777,is_bot:false},chat:{id:777,type:"private"},text}})});
          assert.equal(received.status, 200);
        };
        const claim = async () => {
          const response = await fetch(origin + "/v1/workers/" + worker.id + "/claim-experiment",
            {method:"POST",headers:{authorization:"Bearer " + worker.token,"x-pilsner-experiment-schedules":schedule}});
          assert.equal(response.status, 200);
          return (await response.json()).job;
        };
        await issue(250, name + " 2");
        await issue(251, name + " 1 extra");
        assert.equal(await claim(), null);
        await issue(252, name + " 1");
        await issue(252, name + " 1");
        const job = await claim();
        assert.equal(job.prompt, "");
        assert.deepEqual(job.experiment_schedule,writes[0].body.run.experiment_schedule);
        assert.equal(await claim(), null);
      }
      for (const forbidden of [{prompt:"mixing prompts"}, {agent:{provider:"codex"}}, {reply:true}]) {
        const mixed = {...writes[0].body, run:{...writes[0].body.run, ...forbidden}};
        const response = await fetch(origin + prefix + "/triggers/" + name + "/validate", {
          method:"POST", headers:{authorization:"Bearer " + admin}, body:JSON.stringify(mixed),
        });
        assert.equal(response.status, 422);
      }
      await research.close();
    }
  } finally { await browser.close(); }
  console.log("PASS: agent choices, direct message authoring and activity, Research review and publish, validation, and responsive fit");
} finally {
  if (hub.exitCode === null) {
    hub.kill("SIGTERM");
    await once(hub, "exit", {signal: AbortSignal.timeout(10_000)});
  }
  await rm(state,{recursive:true,force:true});
}
