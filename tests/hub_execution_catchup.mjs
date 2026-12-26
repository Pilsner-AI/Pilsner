import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { readFile, writeFile } from "node:fs/promises";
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

await hubRequest("/v1/organizations/demo/triggers/fixture/dispatch", bootstrap, { delivery_key: randomUUID() }, 202);
const { job } = await hubRequest("/v1/workers/" + worker + "/claim", workerToken, null, 200);
assert.equal(job.workspace, workspace);
const sockets = [];
async function open(after, rejectedStatus) {
  const socket = new WebSocket("ws://" + host + "/ws/hub-execution", {
    handshakeTimeout: 5000,
    headers: {
      authorization: "Bearer " + local,
      "x-pilsner-execution-id": job.run_id,
      "x-pilsner-execution-lease": job.lease_token,
      "x-pilsner-execution-after-seq": String(after),
    },
  });
  sockets.push(socket);
  const messages = [];
  socket.on("message", raw => {
    const frame = JSON.parse(raw.toString());
    assert.equal(frame.type, "session");
    messages.push(frame.message);
  });
  if (!rejectedStatus) await once(socket, "open", { signal: AbortSignal.timeout(6000) });
  else {
    const [, response] = await once(socket, "unexpected-response", { signal: AbortSignal.timeout(6000) });
    response.resume();
    assert.equal(response.statusCode, rejectedStatus);
  }
  return { socket, messages };
}

async function until(read, description) {
  const deadline = Date.now() + 6000;
  while (Date.now() < deadline) {
    const result = read();
    if (result) return result;
    await delay(10);
  }
  assert.fail("Missing " + description);
}

function stream(link) {
  return link.messages.filter(frame => frame.type === "hub.execution.agent.stream").map(frame => frame.payload);
}

const text = (link, target) => until(() => stream(link).find(frame => frame.event.item?.text === target), target);
const emit = (name) => writeFile(resolve(cwd, name), "");
const missed = Array.from({ length: 30 }, (_, i) => "fixture-missed-" + String(i).padStart(2, "0"));

try {
  await open("-1", 400);
  await open(99, 403);
  const first = await open(0);
  first.socket.send(JSON.stringify({ type: "session", message: {
    type: "hub.execution.agent.create.request", executionId: job.run_id, provider: "codex",
    requestId: randomUUID(), cwd, workspaceId: workspace, prompt: job.prompt,
  } }));
  const before = await text(first, "fixture-before");
  assert.ok(Number.isSafeInteger(before.seq) && before.seq > 0);
  const turn = before.event.turnId;
  assert.ok(typeof turn === "string" && turn.length > 0);
  await open(Number.MAX_SAFE_INTEGER, 403);

  const witness = await open(before.seq);
  const closed = once(first.socket, "close", { signal: AbortSignal.timeout(5000) });
  first.socket.terminate();
  await closed;
  await emit(".emit-while-away");
  await text(witness, missed.at(-1));

  const recovered = await open(before.seq);
  await text(recovered, missed[0]);
  await emit(".emit-at-boundary");
  await text(recovered, "fixture-boundary");
  await emit(".emit-live-tail");
  await text(recovered, "fixture-live");
  const completed = await until(() => stream(recovered).find(frame => frame.event.type === "turn_completed"),
    "turn completion after the live tail");
  await until(() => stream(witness).find(frame => frame.event.type === "turn_completed"), "witness turn completion");

  const result = stream(recovered);
  assert.deepEqual(result, stream(witness));
  assert.deepEqual(result.filter(frame => frame.event.item?.text).map(frame => frame.event.item.text),
    [...missed, "fixture-boundary", "fixture-live"]);
  assert.ok(result.every((frame, index) => frame.seq > (index ? result[index - 1].seq : before.seq)));
  assert.ok(result.every(frame => frame.event.turnId === turn));
  assert.ok(result.every(frame => frame.agentId === before.agentId && frame.executionId === job.run_id));
  const settled = await open(completed.seq);
  await until(() => settled.messages.find(frame => frame.type === "hub.execution.agent.update"), "settled snapshot");
  await delay(250);
  assert.deepEqual(stream(settled), []);
  assert.equal(await readFile(resolve(cwd, ".fixture-turn-starts"), "utf8"), "started\n");
  console.log("PASS: recovered 30 missed events, crossed the replay boundary, and followed the same turn to completion without duplicates");
} finally {
  for (const socket of sockets) {
    socket.on("error", () => {});
    socket.terminate();
  }
}
