import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { readFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const [deps, host, hub, cwd, workspace, worker] = process.argv.slice(2);
const { WebSocket } = createRequire(resolve(deps, "package.json"))("ws");
const { FIXTURE_DAEMON_TOKEN: local, FIXTURE_WORKER_TOKEN: workerToken, FIXTURE_HUB_TOKEN: bootstrap } = process.env;
assert.ok(local && workerToken && bootstrap);
assert.match(host, /^127\.0\.0\.1:\d+$/);
assert.match(hub, /^http:\/\/127\.0\.0\.1:\d+$/);

async function hubRequest(path, bearer, body, expected) {
  const response = await fetch(hub + path, {
    method: "POST", headers: { authorization: "Bearer " + bearer, "content-type": "application/json" },
    ...(body ? { body: JSON.stringify(body) } : {}),
    signal: AbortSignal.timeout(5000),
  });
  assert.equal(response.status, expected, path);
  return response.json();
}

async function claim() {
  await hubRequest("/v1/organizations/demo/triggers/fixture/dispatch", bootstrap, { delivery_key: randomUUID() }, 202);
  const { job } = await hubRequest("/v1/workers/" + worker + "/claim", workerToken, null, 200);
  assert.equal(job.workspace, workspace);
  return job;
}

const sockets = [];
async function open(job) {
  const socket = new WebSocket("ws://" + host + "/ws/hub-execution", {
    handshakeTimeout: 5000,
    headers: {
      authorization: "Bearer " + local,
      "x-pilsner-execution-id": job.run_id,
      "x-pilsner-execution-lease": job.lease_token,
    },
  });
  sockets.push(socket);
  socket.frames = [];
  socket.on("message", raw => {
    const frame = JSON.parse(raw.toString());
    assert.equal(frame.type, "session");
    socket.frames.push(frame.message);
  });
  await once(socket, "open", { signal: AbortSignal.timeout(6000) });
  return socket;
}

async function waitFor(read, description) {
  const deadline = Date.now() + 5000;
  while (Date.now() < deadline) {
    const result = await read();
    if (result) return result;
    await delay(20);
  }
  assert.fail("Missing " + description);
}

function send(socket, message) {
  const requestId = randomUUID();
  socket.send(JSON.stringify({ type: "session", message: { ...message, requestId } }));
  return requestId;
}

const matchFrame = (socket, pred) => socket.frames.find(pred)?.payload;
const answer = (socket, requestId) => waitFor(
  () => matchFrame(socket, frame => frame.payload.requestId === requestId), "response to " + requestId,
);
const create = (socket, job) => send(socket, {
  type: "hub.execution.agent.create.request", executionId: job.run_id, provider: "codex",
  cwd, workspaceId: workspace, prompt: job.prompt,
});
const control = (socket, job, action) => answer(socket, send(socket, {
  type: "hub.execution.control.request", executionId: job.run_id, action,
}));
const starts = () => readFile(resolve(cwd, ".fixture-turn-starts"), "utf8").catch(error => {
  if (error.code === "ENOENT") return "";
  throw error;
});

try {
  const job = await claim();
  const original = await open(job);
  // Suspend reads so even an early, successful create response is lost.
  original.pause();
  create(original, job);
  await waitFor(starts, "initial provider turn");
  assert.deepEqual(original.frames, []);
  const disconnected = once(original, "close", { signal: AbortSignal.timeout(5000) });
  original.terminate();
  await disconnected;

  const recovered = await open(job);
  const update = await waitFor(() => matchFrame(recovered, frame => frame.type === "hub.execution.agent.update"),
    "automatic reattachment snapshot");
  assert.equal(update.executionId, job.run_id);
  assert.equal(update.agent.workspaceId, workspace);
  assert.equal(update.agent.id, update.agentId);
  assert.equal((await control(recovered, job, "interrupt")).success, true);
  const stopped = await waitFor(() => matchFrame(recovered, frame => frame.type === "hub.execution.agent.stream"
    && frame.payload.event.type === "turn_canceled"), "continued live stream");
  assert.equal(stopped.agentId, update.agentId);

  const replay = await answer(recovered, create(recovered, job));
  assert.equal(replay.success, true);
  assert.equal(replay.agentId, update.agentId);
  assert.equal((await control(recovered, job, "archive")).success, true);

  const otherJob = await claim();
  const other = await open(otherJob);
  assert.equal((await control(other, job, "archive")).success, false);
  assert.equal((await control(other, otherJob, "archive")).success, false);
  assert.equal(other.frames.some(frame => frame.type === "hub.execution.agent.update"), false);
  assert.equal(await starts(), "started\n");
  console.log("PASS: lost create response recovered the same agent, restored controls and live stream, and started one turn");
} finally {
  for (const socket of sockets) socket.terminate();
}
