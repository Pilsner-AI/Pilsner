#!/usr/bin/env python3
"""Exercise exactly-once paired SDK queue admission with synthetic loopback peers."""
import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from mcp_fixture import FixtureHost


BLOCK = "Hold the synthetic turn"
PROMPT = "Queue one paired message"
MESSAGE_ID = "paired-sdk_message-01"


def provider(root):
    agent = os.environ["PILSNER_AGENT_ID"]
    thread = f"thread-{agent}"

    def emit(**event):
        print(json.dumps({"jsonrpc": "2.0", **event}), flush=True)

    for line in sys.stdin:
        frame = json.loads(line)
        method = frame["method"]
        if method == "initialized":
            continue
        if method == "initialize":
            emit(id=frame["id"], result={"userAgent": "codex/0.159.0"})
        elif method in ("thread/start", "thread/resume"):
            if method == "thread/resume":
                assert frame["params"]["threadId"] == thread
            emit(id=frame["id"], result={"thread": {"id": thread}})
        elif method == "turn/start":
            prompt = "".join(part["text"] for part in frame["params"]["input"] if part["type"] == "text")
            turn = f"turn-{uuid4().hex}"
            with (root / "turns.jsonl").open("a") as journal:
                print(json.dumps({"agent": agent, "prompt": prompt}), file=journal)
            emit(id=frame["id"], result={"turn": {"id": turn}})
            emit(method="turn/started", params={"threadId": thread, "turn": {"id": turn}})
            if prompt == BLOCK:
                deadline = time.monotonic() + 35
                while not (root / "release-blocker").exists():
                    assert time.monotonic() < deadline, "synthetic blocker timed out"
                    if select.select([sys.stdin], [], [], .05)[0]:
                        assert not sys.stdin.readline(), "the blocked turn received an unrelated control"
                        return
            emit(method="item/agentMessage/delta", params={
                "threadId": thread, "turnId": turn, "itemId": f"message-{turn}",
                "delta": f"Synthetic reply: {prompt}",
            })
            emit(method="turn/completed", params={
                "threadId": thread, "turn": {"id": turn, "status": "completed"},
            })
        else:
            raise AssertionError("unexpected provider method")


PROBE = r"""
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";
import { setTimeout as pause } from "node:timers/promises";

const [, sdk, url, remoteId, remoteAgentId, localAgentId, phase, text, messageId] = process.argv;
const { createPaseoClient } = await import(pathToFileURL(sdk).href);
const owner = createPaseoClient({
  url, reconnect: { enabled: false }, connectTimeoutMs: 3000,
  localOwnerCredential: () => process.env.SDK_LOCAL_OWNER,
});
const expiration = Symbol();
async function bounded(operation) {
  const timer = new AbortController();
  try {
    const result = await Promise.race([operation, pause(6000, expiration, {signal: timer.signal})]);
    assert.notEqual(result, expiration, "SDK operation timed out");
    return result;
  } finally {
    timer.abort();
  }
}
async function refused(operation) {
  await assert.rejects(bounded(operation), error =>
    error?.code !== "ERR_ASSERTION" && error?.name !== "AbortError");
}
let route;
try {
  await bounded(owner.connect());
  route = await bounded(owner.hosts.client(remoteId));
  const agents = await bounded(route.agents.list({ scope: "active" }));
  assert.ok(agents.entries.some(row => row.agent.id === remoteAgentId));
  assert.ok(!agents.entries.some(row => row.agent.id === localAgentId));
  const agent = route.agents.ref(remoteAgentId);
  const local = await bounded(owner.agents.list({ scope: "active" }));
  assert.ok(local.entries.some(row => row.agent.id === localAgentId));
  assert.ok(!local.entries.some(row => row.agent.id === remoteAgentId));
  const selected = { messageId, activeTurnBehavior: "queue" };
  assert.equal(route.canQueuePrompt, phase !== "observe");
  await refused(agent.run(text, { ...selected, messageId: "unavailable-run" }));
  const wrongTarget = route.agents.ref(localAgentId);
  if (phase === "observe") {
    await refused(agent.send(text, selected));
  } else {
    for (const disallowed of [
      { messageId: "implicit" },
      { activeTurnBehavior: "queue", messageId: "" },
      { activeTurnBehavior: "queue", messageId: "a".repeat(129) },
      { activeTurnBehavior: "queue", messageId: "bad/id" },
      { activeTurnBehavior: "queue", messageId: "bad.id" },
      { activeTurnBehavior: "queue", messageId: "caf\u00e9" },
      { activeTurnBehavior: "interrupt", messageId: "interrupt" },
      { activeTurnBehavior: "steer", messageId: "steer" },
      { activeTurnBehavior: "queue", messageId: "sender", sourceAgentId: localAgentId },
    ]) {
      await refused(agent.send(text, disallowed));
    }
    await refused(wrongTarget.send(text, selected));
    await bounded(agent.send(text, selected));
    await bounded(agent.send(text, selected));
    await refused(agent.send(text + " changed", selected));
  }
} finally {
  await route?.dispose();
  await owner.close();
}
"""


def exercise(binary, sdk, root):
    local, remote = root / "local", root / "remote"
    env = {"PATH": os.environ["PATH"], "HOME": str(root), "TMPDIR": str(root),
           "LANG": "C.UTF-8", "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1",
           "GIT_CONFIG_GLOBAL": os.devnull}
    with ExitStack() as stack:
        relay = stack.enter_context(subprocess.Popen(
            [binary.with_name("pilsner-relay"), "--listen", "127.0.0.1:0"],
            stderr=subprocess.PIPE, text=True, env=env,
        ))

        def stop_relay():
            if relay.poll() is None:
                relay.terminate()
                try:
                    relay.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    relay.kill()
                    relay.wait(timeout=5)

        stack.callback(stop_relay)
        assert select.select([relay.stderr], [], [], 10)[0], "relay did not start"
        address = relay.stderr.readline().strip().split()[-1]
        assert address.startswith("127.0.0.1:")
        relay_url = f"ws://{address}"
        secrets = [relay_url]

        def cli(home, *args, stdin=None):
            result = subprocess.run([binary, "--home", home, "--json", *args], cwd=root, env=env,
                                    input=stdin, capture_output=True, text=True, timeout=30)
            assert result.returncode == 0, f"fixture CLI {args[:2]} failed"
            return json.loads(result.stdout)

        def start(home, remote_host=False):
            home.mkdir(mode=0o700)
            config = {"listen": "127.0.0.1:0", "providers": {
                "codex": {"command": sys.executable, "probe": False,
                          "args": ["-B", str(Path(__file__).resolve()), "--provider", str(root)],
                          "models": [{"id": "fixture-model", "label": "Fixture", "isDefault": True}]},
                **{provider: {"disabled": True, "probe": False}
                   for provider in ("claude", "copilot", "omp", "opencode", "pi")},
            }}
            if remote_host:
                config["relayUrl"] = relay_url
            (home / "config.json").write_text(json.dumps(config))
            fixture = stack.enter_context(FixtureHost(binary, home, env))
            return fixture, fixture.start()

        self_host, self_ep = start(local)
        peer_host, peer_ep = start(remote, True)
        remote_id = peer_ep["serverId"]

        def create(home):
            checkout = root / f"checkout-{home.name}"
            checkout.mkdir(mode=0o700)
            workspace = cli(home, "workspace", "create", checkout)["id"]
            return cli(home, "rpc", "agent.create", json.dumps({
                "workspaceId": workspace, "provider": "codex", "model": "fixture-model",
                "title": f"Paired send {home.name} fixture",
            }))["id"]

        local_agent, remote_agent = create(local), create(remote)

        def pair(scope):
            invite = cli(remote, "host", "invite", *(["--interact"] if scope == "interact" else []))["invitation"]
            secrets.append(invite)
            result = cli(local, "host", "pair", "--name", f"queue-fixture-{scope}", stdin=invite)
            assert result["scope"] == scope and result["id"] == remote_id
            secrets.append(result["device_id"])

        def run(phase, endpoint):
            token = (local / "runtime/local-credential").read_text().strip()
            url = f'ws://{endpoint["listen"]}/ws'
            result = subprocess.run(
                ["node", "--input-type=module", "-e", PROBE, sdk, url, remote_id,
                 remote_agent, local_agent, phase, PROMPT, MESSAGE_ID], cwd=root,
                stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=90,
                env={**env, "SDK_LOCAL_OWNER": token},
            )
            assert all(secret not in result.stdout + result.stderr for secret in [*secrets, token])
            assert result.returncode == 0, (phase, result.stderr)

        def records():
            journal = root / "turns.jsonl"
            return [json.loads(line) for line in journal.read_text().splitlines()] if journal.exists() else []

        def await_records(count):
            deadline = time.monotonic() + 10
            while len(records()) < count and time.monotonic() < deadline:
                time.sleep(.05)
            assert len(records()) == count

        pair("observe")
        run("observe", self_ep)
        assert not records()
        assert not cli(remote, "queue", "list", remote_agent)
        cli(local, "host", "remove", remote_id)

        pair("interact")
        cli(remote, "send", remote_agent, "--no-wait", BLOCK)
        await_records(1)
        try:
            run("interact", self_ep)
            pending = cli(remote, "queue", "list", remote_agent)
            assert len(pending) == 1 and not pending[0]["held"], pending
            assert all(secret not in json.dumps(pending) for secret in secrets)
            assert records() == [{"agent": remote_agent, "prompt": BLOCK}]
        finally:
            (root / "release-blocker").touch()
        assert cli(remote, "wait", remote_agent, "--timeout", "20s")["status"] == "idle"
        await_records(2)

        new_peer = peer_host.restart()
        new_self = self_host.restart()
        assert new_peer["serverId"] == remote_id and new_self["serverId"] == self_ep["serverId"]
        run("replay", new_self)
        assert not cli(remote, "queue", "list", remote_agent)
        assert not cli(local, "queue", "list", local_agent)
        assert records() == [{"agent": remote_agent, "prompt": BLOCK},
                             {"agent": remote_agent, "prompt": PROMPT}]
        history = cli(remote, "logs", remote_agent)
        assert all(secret not in json.dumps(history) for secret in secrets)
        submitted = [row["data"]["text"] for row in history if row["kind"] == "user_message"]
        assert submitted == [BLOCK, PROMPT], submitted
        assert not any(row["kind"] == "user_message" for row in cli(local, "logs", local_agent))
    print("PASS: Observe refusal, Interact explicit queue, one routed turn, conflict refusal and restart replay")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--provider"]:
        assert sys.argv[3:] == ["app-server"]
        provider(Path(sys.argv[2]))
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("binary", type=Path)
        parser.add_argument("sdk", type=Path)
        args = parser.parse_args()
        os.umask(0o077)
        with tempfile.TemporaryDirectory(prefix="pilsner-paired-sdk-send-") as temp:
            exercise(args.binary.resolve(strict=True), args.sdk.resolve(strict=True), Path(temp).resolve())
