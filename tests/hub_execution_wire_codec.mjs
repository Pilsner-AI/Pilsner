import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { setTimeout as delay } from "node:timers/promises";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, older, current, host, hub, cwd, workspaceId, worker] = process.argv.slice(2);
const local = process.env.FIXTURE_DAEMON_TOKEN;
const workerToken = process.env.FIXTURE_WORKER_TOKEN;
const bootstrap = process.env.FIXTURE_HUB_TOKEN;
assert.ok(local && workerToken && bootstrap);
assert.match(host, /^127\.0\.0\.1:\d+$/);
assert.match(hub, /^http:\/\/127\.0\.0\.1:\d+$/);

async function task(path, bearer, method, body, expected) {
  const response = await fetch(hub + path, {
    method, headers: { authorization: "Bearer " + bearer, "content-type": "application/json" },
    ...(body ? { body: JSON.stringify(body) } : {}),
  });
  assert.equal(response.status, expected, path);
  if (expected !== 204) return response.json();
}

await withPinnedClients(deps, older, current, async (label, {
  HubExecutionAgentCreateRequestSchema, HubExecutionAgentValidateRequestSchema,
  HubExecutionControlRequestSchema, HubExecutionOutboundMessageSchema,
  WSInboundMessageSchema, WSOutboundMessageSchema,
}, WebSocket) => {
  function open(headers) {
    return new Promise((resolve, reject) => {
      const socket = new WebSocket("ws://" + host + "/ws/hub-execution", { headers, handshakeTimeout: 6500 });
      socket.once("open", () => resolve(socket));
      socket.once("error", reject);
      socket.once("unexpected-response", (request, response) => {
        // Handling a failed upgrade makes us responsible for closing its HTTP socket.
        request.destroy();
        resolve(response.statusCode);
      });
    });
  }
  const dispatch = () => task("/v1/organizations/demo/triggers/fixture/dispatch", bootstrap,
    "POST", { delivery_key: randomUUID() }, 202);
  const claim = async () => (await task("/v1/workers/" + worker + "/claim", workerToken, "POST", null, 200)).job;
  await dispatch();
  const job = await claim();
  assert.equal(job.workspace, workspaceId);
  const headers = {
    authorization: "Bearer " + local,
    "x-pilsner-execution-id": job.run_id,
    "x-pilsner-execution-lease": job.lease_token,
  };
  assert.equal(await open({ ...headers, origin: "http://localhost" }), 403);
  assert.equal(await open({ ...headers, authorization: "Bearer " + workerToken }), 403);
  assert.equal(await open({ ...headers, authorization: "Bearer not-a-daemon-token" }), 403);
  assert.equal(await open({ ...headers, "x-pilsner-execution-lease": "0".repeat(64) }), 403);
  assert.equal(await open({ ...headers, "x-pilsner-execution-id": randomUUID() }), 403);
  if (label === "0.20.1") {
    assert.equal(await open({ authorization: "Bearer " + local }), 403);
  }

  const socket = await open(headers);
  assert.ok(socket instanceof WebSocket);
  const seen = [];
  const errors = [];
  socket.on("message", raw => {
    try {
      const frame = WSOutboundMessageSchema.parse(JSON.parse(raw.toString()));
      seen.push(HubExecutionOutboundMessageSchema.parse(frame.message));
    } catch (error) { errors.push(error); }
  });
  function send(schema, message) {
    const data = schema.parse({ requestId: randomUUID(), ...message });
    const frame = { type: "session", message: data };
    WSInboundMessageSchema.parse(frame);
    socket.send(JSON.stringify(frame));
    return data.requestId;
  }
  async function wait(predicate) {
    for (let i = 0; i < 160; i++) {
      if (errors.length) throw errors[0];
      const result = seen.find(predicate);
      if (result) return result.payload;
      await delay(35);
    }
    throw new Error("Missing expected Hub execution frame");
  }
  const answer = requestId => wait(message => message.payload.requestId === requestId);
  const control = (action, executionId = job.run_id) => answer(send(HubExecutionControlRequestSchema, {
    type: "hub.execution.control.request", action, executionId,
  }));
  const validate = (path = cwd) => answer(send(HubExecutionAgentValidateRequestSchema, {
    type: "hub.execution.agent.validate.request", provider: "codex", cwd: path,
  }));
  const create = (prompt = job.prompt, extras = {}) => answer(send(HubExecutionAgentCreateRequestSchema, {
    type: "hub.execution.agent.create.request", executionId: job.run_id,
    provider: "codex", cwd, prompt, workspaceId, ...extras,
  }));

  try {
    assert.equal((await validate()).valid, true);
    assert.equal((await validate(cwd + "/other")).valid, false);
    assert.equal((await control("archive")).success, false);
    assert.equal((await create("Unauthorized replacement prompt")).success, false);
    assert.equal((await create(job.prompt, { env: { FIXTURE: "denied" } })).success, false);
    const created = await create();
    assert.equal(created.success, true);
    assert.equal(created.agent.workspaceId, workspaceId);
    assert.equal(created.agent.id, created.agentId);
    const repeat = await create();
    assert.equal(repeat.agentId, created.agentId);
    const stream = await wait(message => message.type === "hub.execution.agent.stream"
      && message.payload.event.item?.text === "Fixture Hub response");
    assert.equal(stream.agentId, created.agentId);
    assert.equal(stream.executionId, job.run_id);
    assert.equal((await control("interrupt", randomUUID())).success, false);
    assert.equal((await control("interrupt")).success, true);
    const stopped = await wait(message => message.type === "hub.execution.agent.stream"
      && message.payload.event.type === "turn_canceled");
    assert.equal(stopped.agentId, created.agentId);
    assert.equal((await control("archive")).success, true);
    const update = await wait(message => message.type === "hub.execution.agent.update"
      && !!message.payload.agent.archivedAt);
    assert.equal(update.agentId, created.agentId);
    if (label === "0.20.1") {
      await task("/v1/workers/" + worker + "/runs/" + job.run_id, workerToken, "POST",
        { lease_token: job.lease_token, status: "interrupted", agent_id: created.agentId }, 204);
    } else {
      await task("/v1/workers/" + worker, workerToken, "DELETE", null, 204);
    }
    await Promise.race([
      new Promise(resolve => socket.once("close", resolve)),
      delay(8500, undefined, { ref: false }).then(() => { assert.equal(socket.readyState, WebSocket.CLOSED); }),
    ]);
    assert.equal(await open(headers), 403);
    console.log("PASS: frozen " + label + " validate/create/stream/update/control with scoped Rust Hub lease");
  } finally {
    socket.close();
  }
});
