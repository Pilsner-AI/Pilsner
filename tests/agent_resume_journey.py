#!/usr/bin/env python3
"""Resume and cancel a saved conversation without reloading its provider."""
import argparse
import json
import os
import shutil
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire
from prompt_journey import PNG, THREAD, eventually


def exercise(binary, root, sdk):
    home = root / "home"
    home.mkdir(mode=0o700)
    checkout = root / "checkout"
    checkout.mkdir()
    (root / "image.png").write_bytes(PNG)
    journal = root / "native.jsonl"
    fixture = Path(__file__).resolve().with_name("prompt_provider.py")
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True} for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {"command": sys.executable, "args": ["-B", str(fixture), str(root)], "probe": False},
        },
    }))
    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root),
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args], cwd=checkout, env=env,
                                capture_output=True, check=True, timeout=30)
        return json.loads(result.stdout)

    def connect(endpoint):
        return Wire(endpoint["listen"], (home / "runtime/local-credential").read_text().strip(),
                    str(uuid4()))

    def exchange(wire, kind, reply, **fields):
        request = str(uuid4())
        wire.send(kind, requestId=request, **fields)
        return wire.receive(reply, request, timeout=15)

    def prompts():
        return [json.loads(line)["prompt"] for line in journal.read_text().splitlines()]

    def resume(wire, *, denied=False, **fields):
        request = {"handle": {"provider": "codex", "sessionId": THREAD}, **fields}
        return exchange(wire, "resume_agent_request", "rpc_error" if denied else "status", **request)

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        workspace = cli("workspace", "create", checkout)["id"]
        agent = cli("run", "--workspace", workspace, "--no-wait", "Initial fixture history")["id"]
        assert cli("wait", agent)["status"] == "idle"
        assert prompts() == ["Initial fixture history"]
        with connect(endpoint) as wire:
            invalid = resume(wire, denied=True, handle={"provider": "codex", "sessionId": "unknown"})
            assert invalid["code"] == "agent_resume_failed", invalid
            refused = resume(wire, denied=True, overrides={"cwd": str(root)})
            assert refused["error"] == invalid["error"], refused
            busy_cancel = exchange(wire, "cancel_agent_request", "cancel_agent_response", agentId="unknown")
            assert busy_cancel["agent"] is None and busy_cancel["error"], busy_cancel
            idle = exchange(wire, "cancel_agent_request", "cancel_agent_response", agentId=agent)
            assert idle["agent"]["id"] == agent and idle["error"] is None, idle
            wire.send("cancel_agent_request", agentId=agent)
            assert exchange(wire, "ping", "pong")
            original = resume(wire, overrides={"cwd": str(checkout)})
            assert original["status"] == "agent_resumed" and original["agentId"] == agent, original
            assert original["agent"]["persistence"] == {"provider": "codex", "sessionId": THREAD}, original

        cli("rpc", "agent.archive", json.dumps({"id": agent}))
        endpoint = host.restart()
        with connect(endpoint) as wire:
            restored = resume(wire)
            assert restored["agentId"] == agent and restored["agent"]["archivedAt"] is None, restored
            assert restored["timelineSize"] == original["timelineSize"] >= 2, restored
            assert resume(wire)["agentId"] == agent
            assert prompts() == ["Initial fixture history"]
            cli("agent", "send", agent, "--no-wait", "Hold for CLI timeout")
            eventually(lambda: prompts()[-1] == "Hold for CLI timeout", "held provider work not dispatched")
            assert resume(wire)["agent"]["status"] == "running"
            cli("agent", "send", agent, "--no-wait", "--behavior", "queue", "Leave this queued")
            cancelled = exchange(wire, "cancel_agent_request", "cancel_agent_response", agentId=agent)
            assert cancelled["error"] is None, cancelled
            assert cli("wait", agent)["status"] == "idle"
            queue = cli("queue", "list", agent)
            assert len(queue) == 1 and queue[0]["held"], queue
            exchange(wire, "cancel_agent_request", "cancel_agent_response", agentId=agent)
            assert cli("queue", "list", agent) == queue
            assert resume(wire)["agentId"] == agent
            assert cli("queue", "list", agent) == queue
            assert prompts() == ["Initial fixture history", "Hold for CLI timeout"]
            refreshed = exchange(wire, "refresh_agent_request", "status", agentId=agent)
            assert refreshed["status"] == "agent_refreshed" and refreshed["agentId"] == agent, refreshed
            assert prompts() == ["Initial fixture history", "Hold for CLI timeout"]
        if sdk:
            node = shutil.which("node")
            assert node, "Node required for the pinned SDK checks"
            credential = (home / "runtime/local-credential").read_text().strip()
            subprocess.run([node, Path(__file__).with_name("agent_resume_codec.mjs"), *sdk,
                            endpoint["listen"], agent, THREAD],
                           env={**env, "RESUME_FIXTURE_CREDENTIAL": credential}, check=True, timeout=180)
            assert cli("queue", "list", agent) == queue
            assert prompts() == ["Initial fixture history", "Hold for CLI timeout"]
    print("PASS: saved resume and archived restore, typed and legacy cancel, queue and history preservation")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", type=Path, nargs=3)
    args = parser.parse_args()
    if not __debug__:
        parser.error("Python assertions required")
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-agent-resume-") as temp:
        exercise(args.binary.resolve(strict=True), Path(temp).resolve(), args.sdk)
