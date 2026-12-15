#!/usr/bin/env python3
"""Qualify agent send receipts, queueing and launch scope against a local host."""
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost
from prompt_journey import PNG, eventually


def exercise(binary, root):
    home, checkout = root / "home", root / "checkout"
    home.mkdir(mode=0o700)
    checkout.mkdir()
    image = root / "image.png"
    image.write_bytes(PNG)
    journal = root / "native.jsonl"
    fixture = Path(__file__).resolve().with_name("prompt_provider.py")
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"codex": {"command": sys.executable, "probe": False,
                                "args": ["-B", str(fixture), str(root)]}},
    }))
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root),
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}

    def call(*args, scope=None, fail=False):
        result = subprocess.run([binary, "--home", home, *args], cwd=checkout,
                                env={**env, **(scope or {})}, capture_output=True,
                                text=True, timeout=30)
        if fail:
            assert result.returncode != 0 and not result.stdout, (args, result)
            return result.stderr
        assert result.returncode == 0 and not result.stderr, (args, result)
        return result.stdout

    def raw(*args, **kwargs):
        return json.loads(call("--json", *args, **kwargs))

    def send(*args, **kwargs):
        return json.loads(call("agent", "send", *args, "-o", "json", **kwargs))

    def prompts():
        return [json.loads(row)["prompt"] for row in journal.read_text().splitlines()]

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        workspace = raw("workspace", "create", checkout, "--name", "First")["id"]
        other = raw("workspace", "create", checkout, "--name", "Other")["id"]

        def create(wid):
            return raw("rpc", "agent.create", json.dumps({"workspaceId": wid, "provider": "codex"}))["id"]

        target, caller, foreign = create(workspace), create(workspace), create(other)
        short = target[:-7].upper()
        scope = {"PILSNER_WORKSPACE_ID": workspace, "PILSNER_AGENT_SERVER_ID": endpoint["serverId"]}
        bound = {**scope, "PILSNER_AGENT_ID": caller}
        private = "sensitive synthetic text"
        for ident, launch in (("agt_", scope), (foreign, scope), (caller, bound),
                              (target, {**bound, "PILSNER_AGENT_SERVER_ID": "wrong"}),
                              (target, {**scope, "PILSNER_AGENT_ID": foreign})):
            denied = send(ident, private, scope=launch, fail=True)
            assert denied["error"]["code"] == "SEND_FAILED" and private not in str(denied)
        assert "does not match" in call("send", short, private, "--from-agent", foreign, scope=bound, fail=True)
        assert call("--json", "send", foreign, private, scope=bound, fail=True)
        assert not journal.exists()

        done = send(short, "--prompt", private, "--key", "durable", scope=scope)
        assert done == {"agentId": target, "status": "completed",
                        "message": "Agent completed processing the message"}, done
        assert prompts() == [private]
        assert send(target, private, "--key", "durable") == done
        assert send(target, private, "--behavior", "queue", "--key", "durable", fail=True)["error"]
        daemon.restart()
        assert send(short, private, "--key", "durable") == done
        assert prompts() == [private]
        assert call("send", short, "Quiet", "--quiet").strip() == target
        table = call("send", target, "Plain")
        assert target in table and "completed" in table and "Plain" not in table
        assert json.loads(call("--output", "json", "send", short, "Alias")) == done
        assert send(short, "Fail privately") == {
            "agentId": target, "status": "error", "message": "Agent finished with error"}
        approval = send(short, "Ask for fixture permission")
        assert approval == {"agentId": target, "status": "permission",
                            "message": "Agent is waiting for permission"}
        pending = raw("permission", "list", target)[0]["id"]
        raw("permission", "resolve", target, pending, "deny")
        assert raw("wait", target)["status"] == "idle"

        hold = send(short, "Hold for CLI timeout", "--no-wait")
        assert hold["status"] == "sent" and hold["agentId"] == target
        assert hold["activeTurnBehavior"] == "interrupt"
        eventually(lambda: prompts()[-1] == "Hold for CLI timeout", "missing running turn")
        legacy = raw("send", target, "Legacy queue")
        assert legacy["deliveryStatus"] == "queued" and "agentId" not in legacy
        assert raw("send", target, "Legacy queue keyed", "--key", "old")["accepted"]
        explicit = send(short, "Queued", "--no-wait", "--behavior", "queue")
        assert explicit["status"] == "queued" and explicit["activeTurnBehavior"] == "queue"
        fallback = send(short, "Steer with image", "--image", image, "--no-wait", scope=bound)
        assert fallback["status"] == "queued" and fallback["activeTurnBehavior"] == "queue"
        assert "Steer with image" not in str(fallback)
        assert len(raw("queue", "list", target)) == 4
        assert send(short, "Replace active") == done
        assert not raw("queue", "list", target)
        assert prompts()[-5:-1] == ["Replace active", "Legacy queue", "Legacy queue keyed", "Queued"]
        assert prompts()[-1].startswith("Steer with image") and caller in prompts()[-1]
        assert raw("send", target, "Legacy queue keyed", "--key", "old")["accepted"]
        assert prompts().count("Legacy queue keyed") == 1
        # Stopping a different turn must not turn an undispatched receipt into success.
        send(short, "Hold for CLI timeout", "--no-wait", "--key", "stopped")
        eventually(lambda: prompts().count("Hold for CLI timeout") == 2, "second held turn")
        held_args = (short, "Not dispatched", "--behavior", "queue", "--key", "held")
        assert send(*held_args, "--no-wait")["status"] == "queued"
        raw("agent", "stop", target)
        assert raw("wait", target)["status"] == "idle"
        assert send(*held_args) == {"agentId": target, "status": "error",
                                    "message": "Message is held for review"}
        assert send(*held_args, "--no-wait")["message"] == "Message is held for review"
        pending = raw("queue", "list", target)
        assert len(pending) == 1 and pending[0]["held"]
        raw("queue", "remove", target, pending[0]["id"])
        daemon.restart()
        assert send(*held_args)["message"] == "Message was withdrawn before delivery"
        assert send(*held_args, "--no-wait")["message"] == "Message was withdrawn before delivery"
        assert send(short, "Hold for CLI timeout", "--key", "stopped")["status"] == "error"
        assert "Not dispatched" not in prompts()
        assert prompts().count("Hold for CLI timeout") == 2
        ssh = root / "loopback-ssh"
        ssh.write_text(f'#!/bin/sh\nexec {shlex.quote(sys.executable)} -B '
                       f'{shlex.quote(str(Path(__file__).resolve()))} --ssh "$@"\n')
        ssh.chmod(0o700)
        remote = ("--host", f"ssh://fixture?home={home}")
        transport = {**scope, "PILSNER_SSH_EXECUTABLE": str(ssh), "SEND_BINARY": str(binary)}
        assert send(short, "Over SSH", *remote, scope=transport) == done
        assert prompts().count("Over SSH") == 1
        assert send(foreign, private, *remote, scope=transport, fail=True)["error"]
        assert prompts().count(private) == 1
        print("PASS: scoped send, typed and raw receipts, replay, permission, failure and queue fallback")


if __name__ == "__main__":
    if sys.argv[1] == "--ssh":
        argv = shlex.split(sys.argv[-1])
        assert argv[0] == "pilsner" and argv[-1] == "ssh-stdio"
        os.execv(os.environ["SEND_BINARY"], [os.environ["SEND_BINARY"], *argv[1:]])
    with tempfile.TemporaryDirectory(prefix="pilsner-send-") as tmp:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(tmp))
