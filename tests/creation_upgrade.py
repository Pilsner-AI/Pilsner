#!/usr/bin/env python3
"""Replay pre-upgrade directory and worktree creations with nested agents."""
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


def exercise(previous, current, root):
    home, repo, directory = (root / name for name in ("home", "repo", "directory"))
    for path in (home, repo, directory):
        path.mkdir(mode=0o700)
    provider = Path(__file__).resolve().parents[1] / "crates/providers/tests/provider_fixture.py"
    journal = root / "provider.jsonl"
    config = home / "config.json"
    settings = {
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {"command": sys.executable, "args": ["-B", str(provider), "codex"],
                      "env": {"CODEX_CONTROLS_LOG": str(journal)}, "probe": False},
        },
    }
    config.write_text(json.dumps(settings))
    env = {"HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}

    def cli(binary, *args):
        result = subprocess.run([binary, "--home", home, "--json", *args], cwd=repo, env=env,
                                capture_output=True, text=True, timeout=30)
        assert result.returncode == 0, (args, result.stderr)
        return json.loads(result.stdout)

    def git(*args):
        return subprocess.run(["git", *args], cwd=repo, env=env, capture_output=True,
                              check=True, text=True, timeout=20).stdout

    git("init", "-q", "-b", "main")
    (repo / "pilsner.json").write_text(json.dumps({
        "worktree": {"setup": "printf 'started\\n' >> setup-attempts"},
    }))
    git("add", "pilsner.json")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "seed")

    def schema():
        database = home / "data/pilsner.db"
        with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
            return db.execute("PRAGMA user_version").fetchone()[0]

    def turns():
        if not journal.exists():
            return []
        rows = (json.loads(line) for line in journal.read_text().splitlines())
        return [row["params"]["input"][0]["text"] for row in rows if row["method"] == "turn/start"]

    def wait_for_turns(expected):
        deadline = time.monotonic() + 20
        while (observed := turns()) != expected:
            assert expected[:len(observed)] == observed, observed
            assert time.monotonic() < deadline, observed
            time.sleep(0.025)

    def create(endpoint, request, modern):
        token = (home / "runtime/local-credential").read_text().strip()
        with Wire(endpoint["listen"], token, str(uuid4())) as wire:
            assert (wire.server_info["features"].get("creationLifecycle") is True) is modern
            request_id = str(uuid4())
            wire.send("workspace.create.request", requestId=request_id, **request)
            result = wire.receive("workspace.create.response", request_id, timeout=30)
        assert result["error"] is None and result["workspace"]["id"] and result["agent"]["id"], result
        assert result["agent"]["workspaceId"] == result["workspace"]["id"], result
        return result["workspace"]["id"], result["agent"]["id"], result["workspace"]

    def request(label, source, prompt):
        # Leave IDs unselected, so uniqueness checks cannot hide a duplicate.
        return {"idempotencyKey": f"previous-{label}", "source": source, "title": label,
                "agent": {"config": {"provider": "codex", "title": f"{label} agent"},
                          "initialPrompt": prompt, "clientMessageId": str(uuid4())}}

    prompts = ["Dispatch old directory prompt once", "Dispatch old worktree prompt once"]
    with FixtureHost(previous, home, env) as host:
        endpoint = host.start()
        assert schema() == 26, "PREVIOUS must be the v26 daemon"
        anchor = cli(previous, "workspace", "create", repo)
        settings["trustedWorkspaces"] = [anchor["id"]]
        config.write_text(json.dumps(settings))
        cli(previous, "daemon", "reload")
        directory_request = request("Directory", {"kind": "directory", "path": str(directory)}, prompts[0])
        worktree_request = request("Worktree", {"kind": "worktree", "projectId": anchor["projectId"],
            "action": "branch-off", "baseBranch": "main", "branchName": "fixture-upgrade"}, prompts[1])
        saved_directory = create(endpoint, directory_request, modern=False)
        wait_for_turns(prompts[:1])
        saved_worktree = create(endpoint, worktree_request, modern=False)
        wait_for_turns(prompts)

    setup = Path(saved_worktree[2]["workspaceDirectory"]) / "setup-attempts"
    assert setup.read_text().splitlines() == ["started"]
    worktrees = git("worktree", "list", "--porcelain")
    assert worktrees.splitlines().count("branch refs/heads/fixture-upgrade") == 1
    with FixtureHost(current, home, env) as host:
        upgraded = host.start()
        assert upgraded["serverId"] == endpoint["serverId"]
        assert schema() >= 27, "CURRENT must support creation lifecycle receipts"
        for fields, saved in ((directory_request, saved_directory), (worktree_request, saved_worktree)):
            assert create(upgraded, fields, modern=True)[:2] == saved[:2]
            assert create(upgraded, fields, modern=True)[:2] == saved[:2]
        assert {row["id"] for row in cli(current, "workspace", "list")} == {
            anchor["id"], saved_directory[0], saved_worktree[0],
        }
        assert {row["id"] for row in cli(current, "agent", "list")} == {
            saved_directory[1], saved_worktree[1],
        }

    assert turns() == prompts, turns()
    assert setup.read_text().splitlines() == ["started"]
    assert git("worktree", "list", "--porcelain") == worktrees
    print("PASS: v26 directory and managed worktree retries preserve IDs and do not repeat prompts or setup")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(f"usage: {Path(sys.argv[0]).name} PREVIOUS CURRENT")
    previous, current = (Path(arg).resolve(strict=True) for arg in sys.argv[1:])
    assert previous != current
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-creation-upgrade-") as directory:
        exercise(previous, current, Path(directory).resolve())
