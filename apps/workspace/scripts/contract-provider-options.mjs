import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath, pathToFileURL } from "node:url";

assert.ok(process.argv[2], "Pass the path to the Rust pilsner executable");
const bin = resolve(process.argv[2]);
const { connection } = await import(
  process.env.PILSNER_WORKSPACE_SCRIPTS
    ? pathToFileURL(
        resolve(
          process.env.PILSNER_WORKSPACE_SCRIPTS,
          "test-support/queue-contract.mjs",
        ),
      ).href
    : "./test-support/queue-contract.mjs"
);

const fixture = fileURLToPath(
  new URL("./test-support/options-provider.py", import.meta.url),
);
const root = mkdtempSync(join(tmpdir(), "pilsner-options-"));
const home = join(root, "home");
const cwd = join(root, "project");
const endpoint = join(home, "runtime/endpoint.json");
const credential = join(home, "runtime/local-credential");
const model = "options-fixture";
const thread = "options-fixture-thread";
const draft = { provider: "codex", cwd, model, thinkingOptionId: "medium" };
const enabled = { plan_mode: true, service_tier: "priority" };
const skill = {
  name: "fixture-review",
  description: "Review fixture changes",
  argumentHint: "",
  kind: "skill",
};
mkdirSync(home, { mode: 0o700 });
mkdirSync(cwd, { mode: 0o700 });
writeFileSync(join(cwd, "SKILL.md"), "# Fixture review\n");
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({
    listen: "127.0.0.1:0",
    providers: {
      ...Object.fromEntries(
        ["claude", "copilot", "omp", "opencode", "pi"].map((id) => [
          id,
          { disabled: true },
        ]),
      ),
      codex: {
        command: process.env.PILSNER_TEST_PYTHON ?? "/usr/bin/python3",
        args: ["-B", fixture, root],
        probe: true,
      },
    },
  }),
  { mode: 0o600 },
);

const cli = (...args) =>
  JSON.parse(
    execFileSync(bin, ["--home", home, "--json", ...args], {
      env: { PATH: "/usr/bin:/bin", HOME: home, TMPDIR: tmpdir() },
      encoding: "utf8",
      timeout: 20_000,
    }),
  );
const native = () => {
  const journal = join(root, "calls.jsonl");
  return existsSync(journal)
    ? readFileSync(journal, "utf8")
        .trim()
        .split("\n")
        .filter(Boolean)
        .map(JSON.parse)
    : [];
};
let started = false;
let socket;

async function start() {
  const host = cli("daemon", "start");
  started = true;
  const { listen } = JSON.parse(readFileSync(endpoint, "utf8"));
  assert.match(listen, /^127\.0\.0\.1:\d+$/);
  socket = await connection(listen, {
    type: "hello",
    protocolVersion: 1,
    clientId: randomUUID(),
    clientType: "cli",
    auth: { kind: "localCredential", token: readFileSync(credential, "utf8") },
  });
  return host;
}

async function stop() {
  socket?.close();
  socket = undefined;
  if (!started) return;
  cli("daemon", "stop");
  const deadline = Date.now() + 10_000;
  while (existsSync(endpoint) && Date.now() < deadline) await delay(20);
  assert.ok(!existsSync(endpoint), "Fixture daemon did not stop");
  started = false;
}

const rpc = (...args) => socket.rpc(...args);
const action = (type, agentId, fields) =>
  rpc(type, { agentId, expectedProvider: "codex", ...fields });
const setFeature = (agentId, featureId, value) =>
  action("set_agent_feature_request", agentId, { featureId, value });
const patch = (agentId, options) =>
  action("agent.config.apply.request", agentId, { config: { options } });
const success = (reply, agentId) => {
  assert.equal(reply.agentId, agentId);
  assert.equal(reply.accepted, true, JSON.stringify(reply));
  assert.equal(reply.error, null);
};
const reject = (reply, agentId) => {
  assert.equal(reply.agentId, agentId);
  assert.equal(reply.accepted, false, JSON.stringify(reply));
  assert.ok(reply.error);
};

async function commands(agentId, draftConfig) {
  const result = await rpc("list_commands_request", { agentId, draftConfig });
  assert.equal(result.agentId, agentId);
  assert.equal(result.error, null);
  assert.deepEqual(
    result.commands.find((command) => command.name === skill.name),
    skill,
  );
}

function turn(prompt, planned) {
  const all = native().filter(
    ({ method, params }) =>
      method === "turn/start" && params.input[0].text === prompt,
  );
  assert.equal(all.length, 1, JSON.stringify(all));
  const { params } = all[0];
  assert.equal(params.threadId, thread);
  assert.equal(params.model, model);
  if (planned) {
    assert.equal(params.serviceTier, "priority");
    assert.deepEqual(params.collaborationMode, {
      mode: "plan",
      settings: {
        model,
        reasoning_effort: "medium",
        developer_instructions: null,
      },
    });
  } else {
    assert.ok(
      [undefined, null, "default"].includes(params.serviceTier),
      JSON.stringify(params),
    );
    assert.ok(
      params.collaborationMode == null ||
        params.collaborationMode.mode === "default",
      JSON.stringify(params),
    );
  }
}

function send(agentId, prompt) {
  cli("send", agentId, prompt);
  assert.equal(cli("wait", agentId).status, "idle");
  assert.equal(cli("agent", "inspect", agentId).sessionId, thread);
}

try {
  const before = await start();
  const workspace = cli("workspace", "create", cwd);
  const draftConfig = { ...draft, providerOptions: enabled };
  const outside = await rpc("list_commands_request", {
    agentId: "outside", draftConfig: { ...draft, cwd: root },
  });
  assert.match(outside.error, /not registered/);
  assert.deepEqual(outside.commands, []);
  const controls = await rpc("provider.controls.list.request", { draftConfig });
  assert.equal(controls.provider, "codex");
  assert.equal(controls.error ?? null, null);
  assert.equal(
    controls.controls.find((control) => control.key === "plan_mode")?.type,
    "toggle",
  );
  const speed = controls.controls.find(
    (control) => control.key === "service_tier",
  );
  assert.equal(speed?.type, "select");
  assert.deepEqual(
    speed.choices.find((choice) => choice.value === "priority"),
    { value: "priority", label: "Fast", description: "Faster" },
  );
  assert.equal(controls.options.plan_mode, true);
  assert.equal(controls.options.service_tier, "priority");
  const features = await rpc("list_provider_features_request", { draftConfig });
  assert.equal(features.provider, "codex");
  assert.equal(features.error ?? null, null);
  assert.equal(
    features.features.find((feature) => feature.id === "plan_mode")?.value,
    true,
  );
  assert.equal(
    features.features.find((feature) => feature.id === "service_tier")?.value,
    "priority",
  );
  await commands("draft-options-fixture", draft);

  const first = "Options provided at creation";
  const creationKey = randomUUID();
  const created = await rpc("agent.create.request", {
    workspaceId: workspace.id,
    idempotencyKey: creationKey,
    config: draftConfig,
    initialPrompt: first,
  });
  assert.equal(created.error, null, JSON.stringify(created));
  const id = created.agent.id;
  assert.equal(created.agent.options.plan_mode, true);
  assert.equal(created.agent.options.service_tier, "priority");
  assert.equal(cli("wait", id).status, "idle");
  turn(first, true);
  await commands(id);

  success(await patch(id, { plan_mode: null, service_tier: null }), id);
  const second = "Options cleared by patch";
  send(id, second);
  turn(second, false);
  success(await setFeature(id, "plan_mode", true), id);
  success(await setFeature(id, "service_tier", "priority"), id);
  reject(await setFeature(id, "service_tier", "missing-test-tier"), id);
  reject(await setFeature(id, "arbitrary_fixture_option", true), id);
  reject(await patch(id, { arbitrary_fixture_option: true }), id);

  await stop();
  const after = await start();
  assert.equal(after.serverId, before.serverId);
  const probes = native().length;
  const replay = await rpc("agent.create.request", {
    workspaceId: workspace.id, idempotencyKey: creationKey,
    config: draftConfig, initialPrompt: first,
  });
  assert.equal(replay.agent.id, id);
  assert.equal(native().length, probes);
  const snapshot = await rpc("fetch_agent_request", { agentId: id });
  assert.equal(snapshot.error, null);
  assert.equal(snapshot.agent.options.plan_mode, true);
  assert.equal(snapshot.agent.options.service_tier, "priority");
  assert.equal(snapshot.agent.options.arbitrary_fixture_option, undefined);
  const third = "Options persist after restart";
  send(id, third);
  turn(third, true);

  success(await setFeature(id, "plan_mode", false), id);
  success(await patch(id, { service_tier: null }), id);
  const fourth = "Plan explicitly disabled";
  send(id, fourth);
  turn(fourth, false);
  const configured = cli("agent", "configure", id, "--plan-mode", "true", "--service-tier", "priority");
  assert.deepEqual(configured.providerOptions, enabled);
  const cleared = cli("agent", "configure", id, "--clear-options");
  assert.deepEqual(cleared.providerOptions ?? {}, {});
  cli("agent", "archive", id);
  const archived = await rpc("list_commands_request", { agentId: id, draftConfig: draft });
  assert.match(archived.error, /archived/);
  assert.deepEqual(archived.commands, []);
  cli("agent", "restore", id);
  const calls = native();
  assert.equal(
    calls.filter((event) => event.method === "thread/start").length,
    1,
  );
  assert.ok(
    calls.some(
      (event) =>
        event.method === "thread/resume" && event.params.threadId === thread,
    ),
  );
  for (const method of [
    "model/list",
    "collaborationMode/list",
    "skills/list",
  ]) {
    assert.ok(
      calls.some((event) => event.method === method),
      method,
    );
  }
  assert.ok(
    calls.some(
      (event) =>
        event.method === "skills/list" && event.params.cwds.includes(cwd),
    ),
  );
  assert.deepEqual(
    cli("logs", id)
      .filter((event) => event.kind === "user_message")
      .map((event) => event.data.text),
    [first, second, third, fourth],
  );
  console.log(
    "PASS: pinned Codex controls, skills, checked options, native turns, restart, and session reuse.",
  );
} finally {
  await stop();
  rmSync(root, { recursive: true, force: true });
}
