#!/usr/bin/env python3
"""Exercise the scoped agent update CLI using synthetic, idle agents."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost


def exercise(binary, root):
    home, checkout, other = root / "home", root / "checkout", root / "other"
    for directory in (home, checkout, other):
        directory.mkdir(mode=0o700)
    fixture = Path(__file__).resolve().with_name("crash_provider.py")
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": sys.executable,
                      "args": ["-B", str(fixture), str(root)], "probe": False},
            **{name: {"disabled": True}
               for name in ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }), encoding="utf-8")
    env = {
        "PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root),
        "LANG": "C.UTF-8", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
        "TOKIO_WORKER_THREADS": "2",
    }

    def run(*args, scope=None, fail=False, human=False):
        reply = subprocess.run(
            [binary, "--home", home, *([] if human else ["--json"]), *args],
            env={**env, **(scope or {})}, cwd=checkout,
            capture_output=True, text=True, timeout=60,
        )
        if fail:
            assert reply.returncode != 0 and not reply.stdout.strip(), (args, reply)
            return reply.stderr
        assert reply.returncode == 0, (args, reply)
        return reply.stdout if human else json.loads(reply.stdout)

    def rpc(action, **params):
        return run("rpc", action, json.dumps(params))

    def update(identifier, *options, **expected):
        return run("agent", "update", identifier, *options, **expected)

    help_text = run("agent", "update", "--help", human=True)
    assert all(flag in help_text for flag in ("--name", "--label", "--thinking")), help_text
    assert "required" in update("not-connected", fail=True)
    assert "cannot be used" in update("not-connected", "--name", "bad", "--thinking", "high", fail=True)

    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
        workspace = run("workspace", "create", checkout)["id"]
        away = run("workspace", "create", other)["id"]
        aid = rpc("agent.create", workspaceId=workspace, provider="codex",
                  title="Original", labels={"keep": "yes"})["id"]
        peer = rpc("agent.create", workspaceId=away, provider="codex", title="Peer")["id"]
        original_peer = rpc("agent.get", id=peer)
        scope = {"PILSNER_WORKSPACE_ID": workspace, "PILSNER_AGENT_ID": aid}
        assert "ambiguous" in update("agt_", "--name", "Ambiguous", fail=True).lower()
        assert "not found" in update(peer, "--label", "wrong=space", scope=scope, fail=True).lower()
        update(peer, "--name", "Wrong", scope={"PILSNER_AGENT_ID": aid}, fail=True)
        update(aid, "--name", "Wrong", scope={**scope, "PILSNER_AGENT_ID": peer}, fail=True)
        update(aid, "--name", "Wrong", scope={**scope, "PILSNER_AGENT_SERVER_ID": "other"}, fail=True)
        assert rpc("agent.get", id=peer)["title"] == "Peer"
        for change in [
            ("--name", "New", "--label", "good=1,malformed"),
            ("--name", "New", "--label", "Paseo.parent-agent-id=bad"),
            ("--name", "New", "--thinking", "high"),
            ("--thinking", "unsupported"),
        ]:
            update(aid, *change, scope=scope, fail=True)
            initial = rpc("agent.get", id=aid)
            assert initial["title"] == "Original" and initial["labels"] == {"keep": "yes"}, initial
            assert initial.get("thinkingOptionId") is None, initial
        metadata = update("agt_", "--name", "  Revised  ", "--label", "region=west,team=ops",
                          "--label", "tag=a=b,team=prod,empty=", scope=scope)
        assert metadata == {
            "agentId": aid, "name": "Revised", "labels": "empty=,keep=yes,region=west,tag=a=b,team=prod",
            "thinkingOptionId": None, "noticeType": None, "notice": None,
        }, metadata
        assert rpc("agent.get", id=peer) == original_peer
        thought = update(aid[:-6], "--thinking", " high ", scope=scope)
        assert thought == {**metadata, "thinkingOptionId": "high"}, thought
        daemon.restart()
        state = rpc("agent.get", id=aid)
        assert state["thinkingOptionId"] == "high" and state["title"] == "Revised", state
        assert state["labels"] == {"empty": "", "keep": "yes", "region": "west", "tag": "a=b", "team": "prod"}, state
        human = update(aid, "--label", "region=east", human=True, scope=scope)
        assert "LABELS" in human and "region=east" in human and "high" in human, human
        assert update(aid, "--name", "Final", "-q", human=True, scope=scope).strip() == aid
        yaml = update(aid, "--label", "region=north", "-o", "yaml", human=True, scope=scope)
        assert json.loads(yaml.removeprefix("---\n"))["name"] == "Final"
        assert not (root / "provider.jsonl").exists()
        print("PASS: agent update metadata, thinking, scoped lookup, atomic rejection, and restart")


if __name__ == "__main__":
    if len(sys.argv) != 2 or not Path(sys.argv[1]).is_absolute():
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-agent-update-cli-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
