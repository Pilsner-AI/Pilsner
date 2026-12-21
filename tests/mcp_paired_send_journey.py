#!/usr/bin/env python3
"""Verify paired MCP queue admission and replay across two disposable daemons."""

from contextlib import ExitStack
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost
from sdk_paired_send_journey import BLOCK


PROMPT = "Private paired MCP prompt body"
KEY = "fixture-private-first-idempotency-key"
REPLACEMENT_PROMPT = "Private prompt from replacement device"
REPLACEMENT_KEY = "fixture-private-replacement-idempotency-key"


def exercise(binary, root):
    mcp = binary.with_name("pilsner-mcp")
    relay_bin = binary.with_name("pilsner-relay")
    assert mcp.is_file() and relay_bin.is_file(), "Build the MCP and relay companions"
    manager, destination = root / "manager", root / "destination"
    env = {
        "PATH": os.defpath, "HOME": str(root), "LANG": "C.UTF-8", "TMPDIR": str(root),
        "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
    }
    secrets = ["pilsner-invite-v1.", PROMPT, KEY, REPLACEMENT_PROMPT, REPLACEMENT_KEY, str(root)]
    synthetic = Path(__file__).resolve().with_name("sdk_paired_send_journey.py")
    providers = {
        "codex": {
            "command": sys.executable, "probe": False,
            "args": ["-B", str(synthetic), "--provider", str(root)],
            "models": [{"id": "fixture-model", "label": "Fixture", "isDefault": True}],
        },
        **{provider: {"disabled": True, "probe": False}
           for provider in ("claude", "copilot", "opencode", "pi", "omp")},
    }

    def cli(home, *args, stdin=None):
        proc = subprocess.run(
            [binary, "--home", home, "--json", *args], cwd=root, env=env,
            input=stdin, capture_output=True, text=True, timeout=25,
        )
        assert proc.returncode == 0, f"Fixture CLI {args[0]} failed"
        return json.loads(proc.stdout)

    def start(home, **config):
        home.mkdir(mode=0o700)
        (home / "config.json").write_text(json.dumps({
            "listen": "127.0.0.1:0", "providers": providers, **config,
        }), encoding="utf-8")
        fixture = stack.enter_context(FixtureHost(binary, home, env))
        endpoint = fixture.start()
        secrets.append((home / "runtime/local-credential").read_text().strip())
        return fixture, endpoint["serverId"]

    def create(home, workspace, title):
        return cli(home, "rpc", "agent.create", json.dumps({
            "workspaceId": workspace, "provider": "codex", "title": title,
        }))["id"]

    def workshop(home):
        cwd = root / f"workspace-{home.name}"
        cwd.mkdir()
        return cli(home, "workspace", "create", cwd)["id"]

    def pair(scope, name):
        options = ("--interact",) if scope == "interact" else ()
        token = cli(destination, "host", "invite", *options)["invitation"]
        secrets.append(token)
        registration = cli(manager, "host", "pair", "--name", name, stdin=token)
        secrets.append(registration["device_id"])
        assert registration["id"] == server and registration["scope"] == scope
        return registration["device_id"]

    def send(arguments, *, case, refused=False, workspace=None, caller=None):
        requests = [
            {"id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": {"name": "paired-send-fixture", "version": "1"},
            }},
            {"id": 2, "method": "tools/call", "params": {
                "name": "send_agent_prompt", "arguments": arguments,
            }},
        ]
        payload = "".join(json.dumps({"jsonrpc": "2.0", **req}) + "\n" for req in requests)
        proc = subprocess.run(
            [mcp, "--home", manager, "--cli", binary]
            + (["--workspace-id", workspace] if workspace else []),
            cwd=root, env={**env, **({"PILSNER_AGENT_ID": caller} if caller else {})},
            input=payload, capture_output=True, text=True, timeout=25,
        )
        assert not any(secret in proc.stdout + proc.stderr for secret in secrets), (
            f"Paired send exposed private data: {case}"
        )
        assert proc.returncode == 0, f"MCP process failed: {case}"
        replies = [json.loads(line) for line in proc.stdout.splitlines()]
        assert [reply["id"] for reply in replies] == [1, 2], "MCP reply correlation failed"
        assert replies[0]["result"]["protocolVersion"] == "2025-06-18"
        reply = replies[1]
        result = reply.get("result", {})
        if refused:
            assert "error" in reply or result.get("isError") is True, f"Paired send accepted: {case}"
            assert "structuredContent" not in result, f"Refusal returned a receipt: {case}"
            return
        assert result.get("isError") is False, f"Paired send was refused: {case}"
        receipt = result["structuredContent"]
        assert receipt == json.loads(result["content"][0]["text"])
        assert receipt["success"] is True
        assert receipt["serverId"] == server and receipt["agentId"] == arguments["agentId"]
        assert receipt["activeTurnBehavior"] == "queue" and receipt["deliveryStatus"] == "queued"
        assert isinstance(receipt["messageId"], str) and receipt["messageId"].strip()
        assert {"workspaceId", "cwd", "prompt", "deviceId", "token", "sessionId", "idempotencyKey",
                "sourceAgentId", "provider", "disposition"}.isdisjoint(receipt)
        return receipt["messageId"]

    def journal():
        path = root / "turns.jsonl"
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def await_turns(count):
        deadline = time.monotonic() + 15
        while len(journal()) < count and time.monotonic() < deadline:
            time.sleep(0.05)
        assert len(journal()) == count, f"Expected {count} synthetic provider turns"

    def queue(agent):
        return cli(destination, "queue", "list", agent)

    def messages(home, agent):
        return [row["data"]["text"] for row in cli(home, "logs", agent)
                if row["kind"] == "user_message"]

    def stop_relay(relay):
        if relay.poll() is None:
            relay.terminate()
            try:
                relay.wait(timeout=5)
            except subprocess.TimeoutExpired:
                relay.kill()
                relay.wait(timeout=5)

    with ExitStack() as stack:
        relay = stack.enter_context(subprocess.Popen(
            [relay_bin, "--listen", "127.0.0.1:0"], cwd=root, env=env,
            stderr=subprocess.PIPE, text=True,
        ))
        stack.callback(stop_relay, relay)
        assert select.select([relay.stderr], [], [], 10)[0], "Loopback relay did not start"
        ready = relay.stderr.readline().split()
        assert ready and ready[-1].startswith("127.0.0.1:"), "Expected a loopback relay"
        relay_url = "ws://" + ready[-1]
        secrets.append(relay_url)
        manager_host, manager_id = start(manager)
        destination_host, server = start(destination, relayUrl=relay_url)
        assert manager_id != server
        local_workspace = workshop(manager)
        remote_workspace = workshop(destination)
        local_agent = create(manager, local_workspace, "Local send fixture")
        target = create(destination, remote_workspace, "Remote send fixture")
        other = create(destination, remote_workspace, "Other active remote agent")
        secrets.extend((local_workspace, remote_workspace, "thread-" + target))
        request = {
            "serverId": server, "agentId": target, "prompt": PROMPT,
            "activeTurnBehavior": "queue", "idempotencyKey": KEY,
        }

        pair("observe", "observe-send-fixture")
        send(request, case="Observe registration", refused=True)
        assert not journal() and not queue(target), "Observe admitted a prompt"

        previous_device = pair("interact", "interact-send-fixture")
        cli(destination, "send", target, "--no-wait", BLOCK)
        await_turns(1)
        blocked = [{"agent": target, "prompt": BLOCK}]
        try:
            for field in ("activeTurnBehavior", "idempotencyKey"):
                send({key: value for key, value in request.items() if key != field},
                     case=f"missing {field}", refused=True)
            for case, patch in (
                ("steer", {"activeTurnBehavior": "steer"}),
                ("interrupt", {"activeTurnBehavior": "interrupt"}),
                ("mode override", {"sessionMode": "review"}),
                ("notification request", {"notifyOnFinish": True}),
                ("sender override", {"sourceAgentId": local_agent}),
                ("attachments", {"images": []}),
                ("workspace override", {"workspaceId": remote_workspace}),
                ("empty prompt", {"prompt": " "}),
                ("empty key", {"idempotencyKey": ""}),
                ("overlong key", {"idempotencyKey": "k" * 129}),
                ("prefix target", {"agentId": target[:16]}),
                ("uppercase target", {"agentId": target.upper()}),
                ("padded target", {"agentId": f" {target} "}),
                ("local target", {"agentId": local_agent}),
            ):
                send({**request, **patch}, case=case, refused=True)
            send(request, case="workspace launch scope", workspace=local_workspace, refused=True)
            send(request, case="agent launch scope", caller=local_agent, refused=True)
            assert not queue(target), "A refused request altered the destination queue"

            receipt = send(request, case="first queue admission")
            assert send({**request, "notifyOnFinish": False}, case="immediate replay") == receipt
            send({**request, "prompt": PROMPT + " changed"}, case="changed prompt", refused=True)
            send({**request, "agentId": other}, case="changed target", refused=True)
            pending = queue(target)
            assert len(pending) == 1 and not pending[0]["held"], "Expected one unheld queued prompt"
            assert not queue(other) and journal() == blocked, "A paired send changed the active turn"
        finally:
            (root / "release-blocker").touch()

        expected = blocked + [{"agent": target, "prompt": PROMPT}]
        assert cli(destination, "wait", target, "--timeout", "20s")["status"] == "idle"
        await_turns(2)
        assert journal() == expected and messages(destination, target) == [BLOCK, PROMPT]

        assert destination_host.restart()["serverId"] == server
        assert manager_host.restart()["serverId"] == manager_id
        assert send(request, case="replay after both daemons restart") == receipt
        send({**request, "prompt": PROMPT + " changed"}, case="changed prompt after restart", refused=True)
        send({**request, "agentId": other}, case="changed target after restart", refused=True)
        assert not queue(target) and not queue(other) and journal() == expected
        assert messages(destination, target) == [BLOCK, PROMPT]

        cli(manager, "host", "disable", server)
        send(request, case="disabled registration", refused=True)
        cli(manager, "host", "enable", server)
        assert send(request, case="enabled registration replay") == receipt
        assert cli(destination, "host", "revoke", previous_device)["revoked"] is True
        send(request, case="revoked registration replay", refused=True)

        replacement = pair("interact", "replacement-send-fixture")
        assert replacement != previous_device
        send(request, case="old key on replacement device", refused=True)
        fresh = {**request, "prompt": REPLACEMENT_PROMPT, "idempotencyKey": REPLACEMENT_KEY}
        assert send(fresh, case="fresh key on replacement device") != receipt
        assert cli(destination, "wait", target, "--timeout", "20s")["status"] == "idle"
        await_turns(3)
        assert journal() == expected + [{"agent": target, "prompt": REPLACEMENT_PROMPT}]
        assert messages(destination, target) == [BLOCK, PROMPT, REPLACEMENT_PROMPT]
        assert not messages(destination, other) and not messages(manager, local_agent)
        assert not queue(target) and not queue(other)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-mcp-paired-send-") as temp:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(temp))
    print("PASS: paired MCP queue admission, restart replay, refusal and revocation.")
