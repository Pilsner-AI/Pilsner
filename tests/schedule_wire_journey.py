#!/usr/bin/env python3
"""Exercise graphical schedule WebSocket frames with a synthetic Codex checkout."""

import json
from datetime import datetime
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import UUID, uuid4

from mcp_fixture import FixtureHost


def exercise(binary, root):
    here = Path(__file__).resolve().parent
    home, repo = root / "home", root / "repository"
    home.mkdir(mode=0o700)
    repo.mkdir(mode=0o700)
    provider_log = root / "provider.jsonl"
    provider = here.parent / "crates/providers/tests/provider_fixture.py"
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {
                "command": sys.executable,
                "args": ["-B", str(provider), "codex"],
                "env": {"CODEX_CONTROLS_LOG": str(provider_log), "THINKING_FIXTURE": "high"},
            },
            **{name: {"disabled": True} for name in ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }))
    env = {
        "PATH": os.environ.get("PATH", os.defpath),
        "HOME": str(root),
        "TMPDIR": str(root),
        "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
    }

    def command(*argv, data=None, timeout=30):
        result = subprocess.run(argv, env=env, input=data, capture_output=True, text=True, timeout=timeout)
        assert result.returncode == 0, (argv, result.stderr)
        return result.stdout

    def git(*args, at=repo):
        return command("git", "-C", at, *args).strip()

    def cli(*args, timeout=30):
        return json.loads(command(binary, "--home", home, "--json", *args, timeout=timeout))

    def wire(kind, *, request_id=None, fail=False, **fields):
        request = {"type": "schedule/" + kind, "requestId": request_id or str(uuid4()), **fields}
        data = json.dumps({"request": request})
        reply = json.loads(command("node", here / "home_recovery_wire.mjs", home, data=data))
        assert reply["requestId"] == request["requestId"], reply
        if fail:
            assert isinstance(reply["error"], str) and reply["error"], reply
            assert reply["schedule"] is None, reply
            return reply["error"]
        assert reply["error"] is None, reply
        return reply

    git("init", "-q", "-b", "main")
    (repo / "tracked.txt").write_text("fixture content\n")
    git("add", "tracked.txt")
    git("-c", "user.name=Schedule Fixture", "-c", "user.email=fixture@example.invalid",
        "commit", "-qm", "fixture project")
    head = git("rev-parse", "HEAD")

    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
        source = cli("workspace", "create", repo)["id"]
        prompt = "Synthetic scheduled turn"
        created = wire(
            "create", name="Graphical schedule fixture", prompt=prompt, runOnCreate=False,
            cadence={"type": "cron", "expression": "0 5 1 1 *", "timezone": "UTC"},
            target={"type": "new-agent", "config": {
                "provider": "codex", "model": "fixture/base", "cwd": str(repo),
                "isolation": "local", "archiveOnFinish": True,
            }},
        )["schedule"]
        job = created["id"]
        assert created["status"] == "active" and created["nextRunAt"], created
        assert created["target"]["config"]["isolation"] == "local", created
        assert created["target"]["config"]["archiveOnFinish"] is True, created
        assert wire("logs", scheduleId=job)["runs"] == []

        patch = {"isolation": "worktree", "archiveOnFinish": False, "thinkingOptionId": "high"}
        edit = str(uuid4())
        edited = wire("update", request_id=edit, scheduleId=job, newAgentConfig=patch)["schedule"]
        assert edited["target"]["type"] == "new-agent", edited
        config = edited["target"]["config"]
        assert all(config[key] == val for key, val in patch.items()), config
        assert config["cwd"] == str(repo) and config["model"] == "fixture/base", config
        assert edited["cadence"] == created["cadence"] and edited["prompt"] == prompt, edited
        assert edited["nextRunAt"] == created["nextRunAt"], edited
        assert wire("update", request_id=edit, scheduleId=job, newAgentConfig=patch)["schedule"] == edited
        collision = wire(
            "update", request_id=edit, scheduleId=job, fail=True,
            newAgentConfig={**patch, "archiveOnFinish": True},
        )
        assert "different input" in collision, collision
        wire(
            "update", scheduleId=job, name="must not be written", fail=True,
            newAgentConfig={"cwd": str(root / "missing"), "archiveOnFinish": True},
        )
        for invalid in (
            {"newAgentConfig": {"thinkingOptionId": "unsupported-fixture"}},
            {"newAgentConfig": {"isolation": "container"}},
            {"newAgentConfig": {"archiveOnFinish": "true"}},
            {"newAgentConfig": {"unknown": True}},
            {"maxRuns": 0}, {"expiresAt": "not-a-date"},
        ):
            wire("update", scheduleId=job, name="must not be written", fail=True, **invalid)
        assert wire("inspect", scheduleId=job)["schedule"] == edited

        limited = wire("update", scheduleId=job, maxRuns=2,
                       expiresAt="2099-01-01T00:00:00Z")["schedule"]
        assert limited["maxRuns"] == 2 and limited["expiresAt"] == "2099-01-01T00:00:00Z"
        assert limited["nextRunAt"] == created["nextRunAt"]
        cleared = wire("update", scheduleId=job, maxRuns=None, expiresAt=None)["schedule"]
        assert cleared["maxRuns"] is None and cleared["expiresAt"] is None
        assert cleared["target"] == edited["target"]

        request = str(uuid4())
        ran = wire("run-once", request_id=request, scheduleId=job)["schedule"]
        assert len(ran["runs"]) == 1, ran
        run = ran["runs"][0]
        assert run["status"] == "succeeded", run
        assert isinstance(run["id"], str) and run["id"], run
        timing = [datetime.fromisoformat(run[field]) for field in ("scheduledFor", "startedAt", "endedAt")]
        assert all(value.tzinfo is not None for value in timing), run
        assert timing[0] <= timing[1] <= timing[2], run
        assert run.get("error") is None, run
        aid = "agt_" + UUID(run["agentId"]).hex
        wid = run["workspaceId"]
        assert wid and wid != source, run
        assert cli("wait", aid, timeout=65)["status"] == "idle"

        agent = cli("agent", "inspect", aid)
        workspace = cli("workspace", "inspect", wid)
        assert agent["workspaceId"] == wid and agent["thinkingOptionId"] == "high", agent
        assert agent["archived"] is False and workspace["archived"] is False, (agent, workspace)
        checkout = Path(workspace["cwd"]).resolve(strict=True)
        assert workspace["kind"] == "worktree" and checkout != repo.resolve(), workspace
        assert (checkout / "tracked.txt").read_text() == "fixture content\n"
        assert git("rev-parse", "HEAD", at=checkout) == head
        assert git("rev-parse", "--path-format=absolute", "--git-common-dir", at=checkout) == str(repo / ".git")
        assert f"worktree {checkout}" in git("worktree", "list", "--porcelain").splitlines()
        assert git("rev-parse", "--abbrev-ref", "HEAD") == "main" and not git("status", "--porcelain")
        assert cli("workspace", "inspect", source)["archived"] is False

        repeated = wire("run-once", request_id=request, scheduleId=job)["schedule"]
        assert repeated["runs"] == [run], repeated
        assert wire("inspect", scheduleId=job)["schedule"]["runs"] == [run]
        assert wire("logs", scheduleId=job)["runs"] == [run]
        controls = [json.loads(line) for line in provider_log.read_text().splitlines()]
        starts = [message["params"] for message in controls if message["method"] == "thread/start"]
        turns = [message["params"] for message in controls if message["method"] == "turn/start"]
        assert [call["cwd"] for call in starts] == [str(checkout)], starts
        assert len(turns) == 1 and turns[0]["effort"] == "high", turns
        assert prompt in turns[0]["input"][0]["text"], turns
        changed = wire("update", scheduleId=job, newAgentConfig={"thinkingOptionId": None})["schedule"]
        assert "thinkingOptionId" not in changed["target"]["config"]
        assert changed["runs"] == [run]
        assert cli("agent", "inspect", aid)["thinkingOptionId"] == "high"
        daemon.restart()
        assert wire("inspect", scheduleId=job)["schedule"]["runs"] == [run]
        assert wire("logs", scheduleId=job)["runs"] == [run]
        assert wire("run-once", request_id=request, scheduleId=job)["schedule"]["runs"] == [run]
    print("PASS: graphical schedule patch, rejection, durable run history and replay across restart")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-schedule-wire-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
