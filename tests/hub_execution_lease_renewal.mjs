import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const [deps, host, hub, cwd, workspace, worker] = process.argv.slice(2);
const { WebSocket } = createRequire(resolve(deps, "package.json"))("ws");
const { FIXTURE_DAEMON_TOKEN: local, FIXTURE_WORKER_TOKEN: workerToken, FIXTURE_HUB_TOKEN: bootstrap } = process.env;
assert.ok(local && workerToken && bootstrap);
assert.match(host, /^127\.0\.0\.1:\d+$/);
assert.match(hub, /^http:\/\/127\.0\.0\.1:\d+$/);

async function hubRequest(path, bearer, method, body, expected) {
  const response = await fetch(hub + path, {
    method, headers: { authorization: "Bearer " + bearer, "content-type": "application/json" },
    ...(body ? { body: JSON.stringify(body) } : {}),
    signal: AbortSignal.timeout(5000),
  });
  assert.equal(response.status, expected, path);
  if (expected !== 204) return response.json();
}

await hubRequest("/v1/organizations/demo/triggers/fixture/dispatch", bootstrap,
  "POST", { delivery_key: randomUUID() }, 202);
const workerPath = "/v1/workers/" + worker;
const { job } = await hubRequest(workerPath + "/claim", workerToken, "POST", null, 200);
assert.equal(job.workspace, workspace);
const runPath = workerPath + "/runs/" + job.run_id;
const lease = { lease_token: job.lease_token };
const binding = () => hubRequest(runPath + "/binding", workerToken, "POST", lease, 200);
const original = await binding();
const socket = new WebSocket("ws://" + host + "/ws/hub-execution", {
  handshakeTimeout: 5000,
  headers: {
    authorization: "Bearer " + local,
    "x-pilsner-execution-id": job.run_id,
    "x-pilsner-execution-lease": job.lease_token,
  },
});

async function validate() {
  assert.equal(socket.readyState, WebSocket.OPEN);
  const requestId = randomUUID();
  const cleanup = new AbortController();
  const signal = AbortSignal.any([cleanup.signal, AbortSignal.timeout(5000)]);
  const response = Promise.race([
    once(socket, "message", { signal }),
    once(socket, "close", { signal }).then(() => assert.fail("Socket closed while validating")),
  ]);
  try {
    socket.send(JSON.stringify({
      type: "session",
      message: { type: "hub.execution.agent.validate.request", requestId, provider: "codex", cwd },
    }));
    const [raw] = await response;
    const frame = JSON.parse(raw.toString());
    assert.equal(frame.type, "session");
    assert.equal(frame.message.type, "hub.execution.agent.validate.response");
    assert.equal(frame.message.payload.requestId, requestId);
    assert.equal(frame.message.payload.valid, true);
  } finally {
    cleanup.abort();
  }
}

try {
  await once(socket, "open", { signal: AbortSignal.timeout(6000) });
  await validate();

  // The worker normally sends a running report after eight seconds.
  await delay(8000);
  await hubRequest(runPath, workerToken, "POST", { ...lease, status: "running" }, 204);
  const renewed = await binding();
  assert.ok(renewed.expires_ms > original.expires_ms + 5000);
  await validate();

  // Prove the original deadline has no effect on the already admitted socket.
  await delay(Math.max(0, original.expires_ms + 250 - Date.now()));
  assert.ok(Date.now() > original.expires_ms && Date.now() < renewed.expires_ms);
  await validate();

  const closed = once(socket, "close", { signal: AbortSignal.timeout(8000) });
  await hubRequest(workerPath, workerToken, "DELETE", null, 204);
  await closed;
  assert.equal(socket.readyState, WebSocket.CLOSED);
  console.log("PASS: the same Hub execution socket survives renewal and the old deadline, then closes on revocation");
} finally {
  socket.terminate();
}
