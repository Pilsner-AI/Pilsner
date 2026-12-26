#!/usr/bin/env python3
"""Capture real lifecycle and public tool frames from a disposable daemon."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from acp_bundled_journey import HOPLITE, PRIVATE, RUN_ID, provider as hoplite
from mcp_fixture import FixtureHost
from timeline_notifications_journey import Peer

RESULTS = {"completed": "turn_completed", "failed": "turn_failed", "interrupted": "turn_canceled"}
ANSWER = "Synthetic assistant reply"
FAILURE = "Synthetic provider failure"


def codex():
    thread = "lifecycle-fixture-thread"
    turn = "lifecycle-fixture-turn"

    def emit(**frame):
        print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)

    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        if method == "initialize":
            emit(id=request["id"], result={"userAgent": "codex/0.159.0"})
        elif method == "initialized":
            continue
        elif method in ("thread/start", "thread/resume"):
            emit(id=request["id"], result={"thread": {"id": thread}})
        elif method == "turn/start":
            assert request["params"]["threadId"] == thread
            status = request["params"]["input"][0]["text"]
            assert status in RESULTS
            emit(id=request["id"], result={"turn": {"id": turn}})
            emit(method="turn/started", params={"threadId": thread, "turn": {"id": turn}})
            if status == "completed":
                emit(method="item/agentMessage/delta", params={
                    "threadId": thread, "turnId": turn, "itemId": "fixture-reply", "delta": ANSWER,
                })
            terminal = {"id": turn, "status": status}
            if status == "failed":
                terminal["error"] = {"message": FAILURE}
            emit(method="turn/completed", params={"threadId": thread, "turn": terminal})
        else:
            raise AssertionError(method)


def exercise(binary, root):
    home, cwd = root / "home", root / "project"
    home.mkdir(mode=0o700)
    cwd.mkdir()
    capture = {}
    release = root / "allow-finish"
    release.touch()
    current = str(Path(__file__).resolve())
    providers = {name: {"disabled": True, "probe": False}
                 for name in ("claude", "copilot", "opencode", "pi", "omp")}
    providers.update({
        "codex": {"command": sys.executable, "probe": False,
                  "args": ["-B", current, "--codex"],
                  "models": [{"id": "lifecycle-fixture", "label": "Fixture", "isDefault": True}]},
        HOPLITE: {"adapter": "hoplite", "command": sys.executable, "probe": True,
                  "args": ["-B", current, "--hoplite", str(root / "provider.jsonl"), str(release)]},
    })
    settings = home / "config.json"
    settings.write_text(json.dumps({"listen": "127.0.0.1:0", "providers": providers}))
    settings.chmod(0o600)
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    def cli(*args):
        process = subprocess.run([binary, "--home", home, "--json", *args], env=env, cwd=cwd,
                                 capture_output=True, text=True, timeout=35)
        assert process.returncode == 0, (args, process.stderr)
        return json.loads(process.stdout)

    def turn(peer, agent, prompt, event_type):
        owner = peer.request("agent.timeline.set_subscription.request",
                             "agent.timeline.set_subscription.response",
                             agentIds=[agent])["subscriptionId"]
        peer.capture.clear()
        cli("send", agent, "--no-wait", prompt)
        for _ in range(50):
            body = peer.receive("agent_stream", timeout=25)
            assert (body["agentId"], body["subscriptionId"]) == (agent, owner)
            if body["event"]["type"] == event_type:
                return [wire for _, wire in peer.capture if wire["message"]["type"] == "agent_stream"]
        raise AssertionError(f"Missing {event_type}")

    with FixtureHost(binary, home, env) as daemon:
        listen = daemon.start()["listen"]
        token = (home / "runtime/local-credential").read_text().strip()
        workspace = cli("workspace", "create", cwd)["id"]

        def make(provider):
            return cli("rpc", "agent.create", json.dumps({"workspaceId": workspace, "provider": provider}))["id"]

        for modern in (False, True):
            key = "modern" if modern else "legacy"
            with Peer(listen, token, "00000000-0000-4000-8000-00000000000" + str(int(modern)), modern) as peer:
                capture[key] = {status: turn(peer, make("codex"), status, event) for status, event in RESULTS.items()}
                agent = make(HOPLITE)
                capture[key]["tools"] = turn(peer, agent, "Synthetic workspace tool", "turn_completed")
                peer.history("tools", agent)
                capture[key]["tools_page"] = peer.shots["tools"]
        escaped = json.dumps(capture)
        assert all(secret not in escaped for secret in (token, PRIVATE, RUN_ID))
    return capture


if __name__ == "__main__":
    if sys.argv[1:] == ["--codex", "app-server"]:
        codex()
    elif len(sys.argv) == 4 and sys.argv[1] == "--hoplite":
        hoplite(HOPLITE, "hoplite", Path(sys.argv[2]), Path(sys.argv[3]))
    else:
        assert len(sys.argv) == 3, "Usage: timeline_lifecycle_journey.py PILSNER CAPTURE_JSON"
        with tempfile.TemporaryDirectory(prefix="wire-life-") as directory:
            evidence = exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
        with Path(sys.argv[2]).open("x") as output:
            json.dump(evidence, output)
        print("PASS: captured lifecycle and tool events from a loopback Rust host")
