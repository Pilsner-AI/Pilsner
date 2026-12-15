#!/usr/bin/env python3
"""Exercise agent mode through the CLI and host with an isolated provider profile."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost


MODES = [
    {"id": "write", "label": "Write"},
    {"id": "review", "label": "Review", "description": "Review an existing change"},
    {"id": "audit", "label": "Audit"},
]


def exercise(binary, root):
    home, checkout, other = root / "home", root / "checkout", root / "other"
    for directory in (home, checkout, other):
        directory.mkdir(mode=0o700)
    fixture = Path(__file__).resolve().with_name("crash_provider.py")
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {
                "command": sys.executable, "probe": False,
                "args": ["-B", str(fixture), str(root)],
                "defaultModeId": "write",
                "modes": MODES,
                "agentModeTransitions": {"write": ["review"]},
            },
            **{name: {"disabled": True}
               for name in ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }), encoding="utf-8")
    env = {
        "PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root),
        "LANG": "C.UTF-8", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
        "TOKIO_WORKER_THREADS": "2",
    }

    def cli(*args, scope=None, human=False, fail=False):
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

    def create(workspace, title):
        return cli("rpc", "agent.create", json.dumps({
            "workspaceId": workspace, "provider": "codex", "title": title,
        }))["id"]

    help_text = cli("agent", "mode", "--help", human=True)
    assert "--list" in help_text and "<ID>" in help_text, help_text
    assert "mode" in cli("agent", "mode", "agt_fixture", fail=True).lower()
    assert "id" in cli("agent", "mode", "--list", fail=True).lower()

    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
        workspace = cli("workspace", "create", checkout)["id"]
        away = cli("workspace", "create", other)["id"]
        agent = create(workspace, "CLI mode fixture")
        peer = create(away, "Outside workspace")
        prefix = agent[:-6]
        scope = {"PILSNER_AGENT_ID": agent, "PILSNER_WORKSPACE_ID": workspace}

        assert cli("agent", "mode", "--list", prefix.upper(), scope=scope) == MODES
        assert cli("agent", "mode", "--list", "agt_", scope=scope) == MODES
        human = cli("agent", "mode", "--list", agent, human=True)
        assert all(text in human for text in
                   ("MODE", "LABEL", "DESCRIPTION", "Review an existing change")), human
        assert "ambiguous" in cli("agent", "mode", "--list", "agt_", fail=True).lower()
        assert "ambiguous" in cli("agent", "mode", "agt_", "review", fail=True).lower()
        assert "not found" in cli("agent", "mode", "--list", "missing-agent", fail=True).lower()
        assert "requires configured arguments" in cli("agent", "mode", agent, "missing-mode", fail=True)
        assert "not found" in cli("agent", "mode", "--list", peer, scope=scope, fail=True).lower()
        assert "not found" in cli("agent", "mode", peer, "review", scope=scope, fail=True).lower()
        assert "cannot change its own mode" in cli("agent", "mode", agent, "audit", scope=scope, fail=True)
        assert cli("agent", "inspect", agent).get("modeId") is None
        assert cli("agent", "inspect", peer).get("modeId") is None

        assert cli("agent", "mode", prefix, " review ", scope=scope) == {
            "agentId": agent[:7], "mode": "review",
        }
        assert cli("agent", "inspect", agent)["modeId"] == "review"
        assert "cannot change its own mode" in cli("agent", "mode", agent, "write", scope=scope, fail=True)
        assert not (root / "provider.jsonl").exists()

        daemon.restart()
        assert cli("agent", "inspect", agent)["modeId"] == "review"
        assert cli("agent", "mode", "--list", agent) == MODES
        human = cli("agent", "mode", agent, "audit", human=True)
        assert agent[:7] in human and "audit" in human, human
        assert cli("agent", "inspect", agent)["modeId"] == "audit"
        assert not (root / "provider.jsonl").exists()
        print("PASS: agent mode list and set, resolution, workspace and self-transition checks, and restart")


if __name__ == "__main__":
    if len(sys.argv) != 2 or not Path(sys.argv[1]).is_absolute():
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-agent-mode-cli-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
