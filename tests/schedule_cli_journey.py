#!/usr/bin/env python3
"""Exercise the Paseo v0.21.3 schedule CLI contract against a local Pilsner host."""

from datetime import datetime, timezone
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import uuid

from mcp_fixture import FixtureHost


ROW_FIELDS = {"id", "name", "cadence", "target", "status", "nextRunAt", "lastRunAt"}


def exercise(binary, root):
    home, checkout = root / "home", root / "checkout"
    home.mkdir(mode=0o700)
    checkout.mkdir()
    provider_trace = root / "provider.jsonl"
    provider = Path(__file__).resolve().parents[1] / "crates/providers/tests/provider_fixture.py"
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {
                "command": sys.executable, "args": [str(provider), "codex"],
                "env": {"THINKING_FIXTURE": "1", "CODEX_CONTROLS_LOG": str(provider_trace)},
            },
            **{name: {"disabled": True} for name in ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }), encoding="utf-8")
    env = {
        "PATH": os.defpath,
        "HOME": str(root),
        "TMPDIR": str(root),
        "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
    }

    def git(*args):
        subprocess.run(["git", "-C", checkout, *args], env=env, check=True,
                       capture_output=True, text=True, timeout=30)

    def cli(*args, key=None, fail=False):
        options = ["--key", key] if key is not None else []
        reply = subprocess.run(
            [binary, "--home", home, "--json", *options, *args],
            cwd=checkout, env=env, capture_output=True, text=True, timeout=55,
        )
        if fail:
            assert reply.returncode != 0, (args, reply.stdout, reply.stderr)
            assert not reply.stdout and reply.stderr.strip(), (args, reply.stdout, reply.stderr)
            return None
        assert reply.returncode == 0, (args, reply.stdout, reply.stderr)
        return json.loads(reply.stdout)

    def schedule(*args, **options):
        return cli("schedule", *args, **options)

    def row(value, job_id, status):
        assert value.keys() == ROW_FIELDS, value
        assert value["id"] == job_id and value["status"] == status, value
        assert value["target"] == "new-agent:codex", value
        return value

    git("init", "-b", "main")
    (checkout / "tracked").write_text("fixture checkout\n", encoding="utf-8")
    git("add", "tracked")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-m", "fixture")

    # Pick a calendar date roughly six months out so only our manual run can fire.
    month = (datetime.now(timezone.utc).month + 5) % 12 + 1
    cron = f"0 5 1 {month} *"
    cadence = ("--cron", cron, "--timezone", "UTC")
    original_prompt = "Original schedule CLI prompt"
    run_prompt = "Updated schedule CLI prompt"
    create_args = (
        "create", original_prompt, *cadence, "--name", "Scheduled CLI fixture",
        "--cwd", checkout, "--provider", "codex", "--thinking", "high",
        "--no-archive-on-finish", "--max-runs", "3", "--expires-in", "8h",
    )

    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
        source_id = cli("workspace", "create", checkout)["id"]
        assert schedule("ls") == []
        schedule(
            "create", "Invalid cadence", "--every", "2h", *cadence,
            "--cwd", checkout, "--provider", "codex", fail=True,
        )
        assert schedule("ls", "--all") == []
        schedule("create", "Bad cadence", "--every", "2d", "--provider", "codex", fail=True)

        created = schedule(*create_args, key="schedule-cli-create")
        job_id = created["id"]
        row(created, job_id, "active")
        assert created["cadence"] == f"cron:{cron} (UTC)", created
        assert created["name"] == "Scheduled CLI fixture", created
        assert created["nextRunAt"] and created["lastRunAt"] is None, created
        assert schedule("ls") == [created]
        assert schedule("ls", "--all") == [created]
        original = schedule("inspect", job_id)
        assert original["prompt"] == original_prompt and original["runs"] == [], original
        assert original["maxRuns"] == 3 and original["expiresAt"], original
        assert original["target"]["type"] == "new-agent", original
        config = original["target"]["config"]
        assert config["provider"] == "codex" and config["cwd"] == str(checkout), config
        assert config["archiveOnFinish"] is False and config["thinkingOptionId"] == "high", config
        assert schedule(*create_args, key="schedule-cli-create") == created
        assert schedule("inspect", job_id) == original
        assert schedule("logs", job_id) == []

        paused = row(schedule("pause", job_id), job_id, "paused")
        assert paused["nextRunAt"] is None, paused
        changed = schedule(
            "update", job_id, "--every", "2h", "--name", "", "--prompt", run_prompt,
            "--no-max-runs", "--no-expires-in",
        )
        assert changed["id"] == job_id and changed["status"] == "paused", changed
        assert changed["cadence"]["expression"] == "0 */2 * * *", changed
        assert changed["prompt"] == run_prompt and changed["runs"] == [], changed
        assert changed["name"] is changed["maxRuns"] is changed["expiresAt"] is None, changed
        assert changed["target"]["config"] == config, changed
        restored = schedule("update", job_id, *cadence)
        assert restored["cadence"] == original["cadence"] and restored["nextRunAt"] is None, restored

        run_args = ("run-once", job_id)
        manual = row(schedule(*run_args, key="schedule-cli-run"), job_id, "paused")
        assert manual["lastRunAt"] and manual["nextRunAt"] is None, manual
        assert schedule(*run_args, key="schedule-cli-run") == manual
        ran = schedule("inspect", job_id)
        assert len(ran["runs"]) == 1, ran
        run = ran["runs"][0]
        assert run["status"] == "succeeded" and run["agentId"], run
        logs = schedule("logs", job_id)
        assert logs == [{field: run[field] for field in (
            "id", "status", "startedAt", "output", "error",
        )} | {"agentId": run["agentId"][:7]}], logs

        agents = cli("agent", "list")
        assert len(agents) == 1, agents
        agent_id = agents[0]["id"]
        assert agent_id == "agt_" + uuid.UUID(run["agentId"]).hex, (agent_id, run)
        assert cli("wait", agent_id)["status"] == "idle"
        agent = cli("agent", "inspect", agent_id)
        assert not agent["archived"] and agent["workspaceId"] != source_id, agent
        assert not cli("workspace", "inspect", source_id)["archived"]
        run_workspace = cli("workspace", "inspect", agent["workspaceId"])
        assert not run_workspace["archived"] and run_workspace["cwd"] == str(checkout), run_workspace

        daemon.restart()
        assert schedule(*run_args, key="schedule-cli-run") == manual
        assert schedule("inspect", job_id) == ran
        assert schedule("logs", job_id) == logs
        assert [a["id"] for a in cli("agent", "list")] == [agent_id]
        messages = [json.loads(line) for line in provider_trace.read_text().splitlines()]
        turns = [message["params"] for message in messages if message["method"] == "turn/start"]
        assert len(turns) == 1 and turns[0]["effort"] == "high", turns
        assert turns[0]["input"][0]["text"] == run_prompt, turns

        resumed = row(schedule("resume", job_id), job_id, "active")
        assert resumed["nextRunAt"], resumed
        assert schedule("delete", job_id) == {"id": job_id, "status": "deleted"}
        assert schedule("ls") == []
        schedule("inspect", job_id, fail=True)

        heartbeat = schedule("create", "Heartbeat", "--target", agent_id, "--every", "1d")
        assert schedule("list") == []
        assert schedule("ls", "--all") == [heartbeat]
        schedule("run-once", heartbeat["id"], fail=True)
        assert schedule("delete", heartbeat["id"])["status"] == "deleted"
        immediate = ("create", "Immediate isolated review", "--every", "1d",
                     "--provider", "codex/fixture", "--isolation", "worktree",
                     "--thinking", "high", "--archive-on-finish", "--run-now",
                     "--expires-in", "2d", "--max-runs", "1")
        once = schedule(*immediate, key="immediate-checkout")
        assert schedule(*immediate, key="immediate-checkout") == once
        result = schedule("inspect", once["id"])
        assert len(result["runs"]) == 1 and result["status"] == "completed", result
        assert result["target"]["config"]["isolation"] == "worktree", result
        assert result["target"]["config"]["model"] == "fixture", result
        saved = schedule("update", once["id"], "--model", "fixture/updated",
                         "--mode", "", "--expires-in", "3d", key="relative-edit")
        assert saved["target"]["config"]["model"] == "fixture/updated", saved
        assert saved == schedule("update", once["id"], "--model", "fixture/updated",
                                 "--mode", "", "--expires-in", "3d", key="relative-edit")
        assert schedule("delete", once["id"])["status"] == "deleted"
        print("PASS: schedule CLI rows, validation, updates, manual dispatch, and durable replay")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-schedule-cli-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
