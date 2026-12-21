#!/usr/bin/env python3
"""Exercise the public TypeScript agent and timeline API against the Rust daemon."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost


def provider():
    thread = "thread-" + os.environ["PILSNER_AGENT_ID"]

    def emit(**frame):
        print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)

    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        if method == "initialized":
            continue
        if method == "initialize":
            emit(id=request["id"], result={"userAgent": "codex/0.159.0"})
        elif method in ("thread/start", "thread/resume"):
            if method == "thread/resume":
                assert request["params"]["threadId"] == thread
            emit(id=request["id"], result={"thread": {"id": thread}})
        elif method == "turn/start":
            params = request["params"]
            assert params["threadId"] == thread
            prompt = "".join(part["text"] for part in params["input"] if part["type"] == "text")
            turn = "turn-" + uuid4().hex
            emit(id=request["id"], result={"turn": {"id": turn}})
            emit(method="turn/started", params={"threadId": thread, "turn": {"id": turn}})
            for text in ("Fixture reply: ", prompt):
                emit(method="item/agentMessage/delta", params={
                    "threadId": thread, "turnId": turn, "itemId": "message-" + turn, "delta": text,
                })
            emit(method="turn/completed", params={
                "threadId": thread, "turn": {"id": turn, "status": "completed"},
            })
        else:
            raise AssertionError(method)


PROBE = r"""
import assert from "node:assert/strict";
import { setTimeout as pause } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const { createPaseoClient } = await import(pathToFileURL(process.argv[1]).href);
const [, , listen, serverId, cwd] = process.argv;
const options = {
  url: "ws://" + listen + "/ws",
  password: process.env.SDK_FIXTURE_PASSWORD,
  connectTimeoutMs: 3000,
  reconnect: { enabled: true, baseDelayMs: 50, maxDelayMs: 100 },
};

// Close the exact WebSocket created by the first client. The upstream SDK
// still owns the actual connection, negotiation and restoration on the new one.
const WebSocket = globalThis.WebSocket;
const sockets = [];
const releases = [];
globalThis.WebSocket = class extends WebSocket {
  constructor(...args) {
    super(...args);
    sockets.push(this);
  }
  send(data) {
    if (typeof data === "string" && data.includes('"subscription.release.request"')) {
      const { message } = JSON.parse(data);
      if (message?.type === "subscription.release.request") releases.push(message.subscriptionId);
    }
    return super.send(data);
  }
};

async function until(label, read) {
  const end = Date.now() + 5000;
  do {
    const value = read();
    if (value) return value;
    await pause(25);
  } while (Date.now() < end);
  assert.fail(label);
}
function checkTurn(result, agent, prompt) {
  assert.equal(result.status, "idle", "the synthetic turn completes");
  assert.equal(result.error, null);
  assert.equal(result.lastMessage, "Fixture reply: " + prompt);
  assert.equal(result.final.id, agent.id);
  assert.equal(agent.current().id, agent.id);
}
function assistantText(rows) {
  return rows.filter(item => item.type === "assistant_message").map(item => item.text).join("");
}

const client = createPaseoClient(options);
let survivingAgent;
try {
  assert.equal(client.getConnectionState().status, "idle");
  await client.connect();
  client.ensureConnected();
  assert.equal(client.getConnectionState().status, "connected");

  const created = await client.agents.create({
    cwd, config: { provider: "codex/fixture-model" }, title: "SDK fixture",
    prompt: "initial",
  });
  assert.deepEqual(created.address, { serverId, agentId: created.id });
  assert.equal(created.cwd, cwd);
  checkTurn(await created.waitForFinish(5000), created, "initial");

  const listed = await client.agents.list({ scope: "active" });
  assert.ok(listed.entries.some(row => row.agent.id === created.id));
  const agent = client.agents.ref(created.id);
  assert.equal(agent.current(), null);
  assert.deepEqual((await agent.refresh()).agent, agent.current());
  assert.equal(agent.workspaceId, created.workspaceId);

  const events = [];
  const live = agent.timeline.subscribe(update => events.push(update));
  await live.ready;
  const originalSubscription = live.subscriptionId;
  assert.ok(originalSubscription);
  assert.equal(events.length, 0, "establishing a live subscription does not fetch history");
  const initial = await agent.timeline.refetch({ direction: "tail", limit: 20 });
  assert.ok(assistantText(initial.entries.map(row => row.item)).includes("Fixture reply: initial"));
  assert.ok(initial.endCursor);

  checkTurn(await agent.run("live", { timeoutMs: 5000 }), agent, "live");
  const liveText = () => assistantText(events.flatMap(row => row.event.type === "timeline" ? [row.event.item] : []));
  await until("live assistant output was not delivered", () => liveText().includes("Fixture reply: live"));

  sockets[0].close();
  const restoredIndex = await until("timeline did not restore after socket loss", () => {
    const index = events.findIndex(row => row.event.type === "subscription_restored");
    return index < 0 ? false : index;
  });
  assert.deepEqual(agent.address, { serverId, agentId: agent.id });
  assert.equal(client.getConnectionState().status, "connected");
  assert.equal(events[restoredIndex].agentId, agent.id);
  assert.equal(events[restoredIndex].subscriptionId, live.subscriptionId);
  assert.notEqual(live.subscriptionId, originalSubscription, "restoration assigns a fresh subscription");
  assert.ok(sockets.length > 1, "restore requires a new transport");

  checkTurn(await agent.run("after reconnect", { timeoutMs: 5000 }), agent, "after reconnect");
  await until("restored timeline did not receive output", () => liveText().includes("Fixture reply: after reconnect"));
  assert.equal(events.filter(row => row.event.type === "subscription_restored").length, 1);
  const after = await agent.timeline.refetch({ direction: "after", cursor: initial.endCursor, limit: 40 });
  const afterText = assistantText(after.entries.map(row => row.item));
  assert.ok(afterText.includes("Fixture reply: live") && afterText.includes("Fixture reply: after reconnect"));
  assert.ok(!afterText.includes("Fixture reply: initial"));

  // The latest whole-turn page expands a one-entry tail to the prompt and
  // both assistant deltas, while the previous page stops at that prompt.
  function checkWholeTurn(page, prompt) {
    assert.deepEqual(page.entries.filter(row => row.item.type === "user_message")
      .map(row => row.item.text), [prompt]);
    assert.equal(assistantText(page.entries.map(row => row.item)), "Fixture reply: " + prompt);
  }
  const latestTurn = await agent.timeline.refetch({ direction: "tail", limit: 1, wholeTurns: true });
  checkWholeTurn(latestTurn, "after reconnect");
  assert.equal(latestTurn.hasOlder, true);
  const olderTurn = await agent.timeline.refetch({
    direction: "before", cursor: latestTurn.startCursor, limit: 1, wholeTurns: true,
  });
  checkWholeTurn(olderTurn, "live");
  assert.equal(olderTurn.hasNewer, true);
  assert.ok(olderTurn.entries.every(row => row.seqStart < latestTurn.startCursor.seq));

  // Whole-turn paging must not expand a valid incremental read back over its cursor.
  const firstAssistant = latestTurn.entries.find(row => row.item.type === "assistant_message");
  const incrementalCursor = { ...latestTurn.startCursor, seq: firstAssistant.seqStart - 1 };
  const incremental = await agent.timeline.refetch({
    direction: "after", cursor: incrementalCursor, limit: 1, wholeTurns: true,
  });
  assert.equal(incremental.entries.length, 1);
  assert.equal(incremental.entries[0].item.type, "assistant_message");
  assert.ok(incremental.entries[0].seqStart > incrementalCursor.seq);

  const restoredSubscription = live.subscriptionId;
  await live.release();
  assert.deepEqual(releases, [restoredSubscription]);
  const releasedCount = events.length;
  checkTurn(await agent.run("after release", { timeoutMs: 5000 }), agent, "after release");
  assert.equal(events.length, releasedCount, "release stops this consumer's callbacks");
  assert.ok((await agent.archive()).archivedAt);
  assert.ok(agent.archivedAt);
  assert.ok(!(await client.agents.list({ scope: "active" })).entries.some(row => row.agent.id === agent.id));
  survivingAgent = await client.agents.create({ cwd, config: { provider: "codex/fixture-model" } });
} finally {
  await client.close();
}
assert.equal(client.getConnectionState().status, "disposed");
await until("closing the SDK leaves an open WebSocket",
  () => sockets.every(socket => socket.readyState === WebSocket.CLOSED));
const next = createPaseoClient(options);
try {
  await next.connect();
  const agent = next.agents.ref(survivingAgent.id);
  assert.equal((await agent.refresh()).agent.id, survivingAgent.id);
  assert.equal(agent.archivedAt, null, "closing the first client preserves the agent");
  checkTurn(await agent.run("after client close", { timeoutMs: 5000 }), agent, "after client close");
} finally {
  await next.close();
}
"""


def exercise(binary, sdk, root):
    home, checkout = root / "home", root / "checkout"
    home.mkdir()
    checkout.mkdir()
    password = "fixture-sdk-agent-" + uuid4().hex
    password_file = home / "password"
    password_file.write_text(password + "\n")
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(password_file),
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {
                "command": sys.executable, "probe": False,
                "args": ["-B", str(Path(__file__).resolve()), "--provider"],
                "models": [{"id": "fixture-model", "label": "Fixture", "isDefault": True}],
                "defaultModel": "fixture-model",
            },
        },
    }))
    env = {"HOME": str(root), "PATH": os.environ["PATH"], "TMPDIR": str(root), "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        run = subprocess.run(
            ["node", "--input-type=module", "-e", PROBE, sdk,
             endpoint["listen"], endpoint["serverId"], checkout],
            cwd=checkout, env={**env, "SDK_FIXTURE_PASSWORD": password},
            stdin=subprocess.DEVNULL, capture_output=True, timeout=60,
        )
        assert password.encode() not in run.stderr + run.stdout
        assert run.returncode == 0, run.stderr.decode()
    print("PASS: public SDK agent creation, prompt completion, timeline paging and reconnect, release, and archive")


if __name__ == "__main__":
    if sys.argv[1:] == ["--provider", "app-server"]:
        provider()
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("binary", type=Path)
        parser.add_argument("sdk", type=Path)
        args = parser.parse_args()
        os.umask(0o077)
        with tempfile.TemporaryDirectory(prefix="pilsner-sdk-agents-") as temp:
            exercise(args.binary.resolve(strict=True), args.sdk.resolve(strict=True), Path(temp))
