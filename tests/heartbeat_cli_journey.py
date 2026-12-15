#!/usr/bin/env python3
"""Exercise caller-scoped heartbeat commands against an isolated Pilsner host."""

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
    home, checkout, elsewhere = (root / name for name in ("home", "checkout", "elsewhere"))
    home.mkdir(mode=0o700)
    checkout.mkdir()
    elsewhere.mkdir()
    provider = Path(__file__).resolve().parents[1] / "crates/providers/tests/provider_fixture.py"
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": sys.executable, "args": [str(provider), "codex"]},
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

    def run(*args, context=None, fail=False):
        result = subprocess.run(
            args, env={**env, **(context or {})}, cwd=checkout,
            capture_output=True, text=True, timeout=55,
        )
        if fail:
            assert result.returncode != 0, (args, result.stdout, result.stderr)
            return result.stderr + result.stdout
        assert result.returncode == 0, (args, result.stdout, result.stderr)
        return json.loads(result.stdout)

    def cli(*args, key=None, **options):
        keys = ("--key", key) if key is not None else ()
        return run(binary, "--home", home, "--json", *keys, *args, **options)

    def heartbeat(*args, **options):
        return cli("heartbeat", *args, **options)

    def automation(*args, **options):
        return run(binary.with_name("pilsner-automation"), "--home", home, "--cli", binary,
                   *args, **options)

    def context(agent, workspace):
        return {"PILSNER_AGENT_ID": agent, "PILSNER_WORKSPACE_ID": workspace}

    month = (datetime.now(timezone.utc).month + 5) % 12 + 1
    cron, edited_cron, paused_cron = (f"{minute} 5 1 {month} *" for minute in (0, 15, 30))
    zone, paused_zone = "America/New_York", "Asia/Tokyo"
    name, prompt = "CLI heartbeat fixture", "This calendar heartbeat must remain unlaunched"
    create = ("create", prompt, "--cron", cron, "--timezone", zone, "--name", name,
              "--max-runs", "3", "--expires-in", "8h")

    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
        workspace = cli("workspace", "create", checkout)["id"]
        outside = cli("workspace", "create", elsewhere)["id"]

        def new_agent():
            return cli("rpc", "agent.create", json.dumps({
                "workspaceId": workspace, "provider": "codex",
            }))["id"]

        owner, neighbor = new_agent(), new_agent()
        owner_guid = str(uuid.UUID(owner[4:]))
        owner_context, neighbor_context = context(owner, workspace), context(neighbor, workspace)

        def assert_summary(value, job, status, expression, timezone_name):
            assert value.keys() == ROW_FIELDS, value
            assert value["id"] == job and value["name"] == name, value
            assert value["target"] == f"agent:{owner_guid[:7]}", value
            assert value["cadence"] == f"cron:{expression} ({timezone_name})", value
            assert value["status"] == status and value["lastRunAt"] is None, value
            assert bool(value["nextRunAt"]) == (status == "active"), value

        def assert_no_dispatch():
            assert {agent["id"] for agent in cli("agent", "list")} == {owner, neighbor}
            assert cli("agent", "list", "--archived") == []
            for agent in (owner, neighbor):
                assert not any(row["kind"] == "user_message" for row in cli("logs", agent))

        schedule = automation(
            "cron", "--expression", cron, "--workspace", workspace, "--provider", "codex",
            "--paused", "--name", "Regular schedule fixture", "--prompt", "regular",
        )["id"]
        for missing_or_wrong in (
            {}, {"PILSNER_AGENT_ID": owner}, {"PILSNER_WORKSPACE_ID": workspace},
            context(owner, outside),
            {"PASEO_AGENT_ID": owner_guid, "PASEO_WORKSPACE_ID": workspace},
        ):
            heartbeat(*create, context=missing_or_wrong, fail=True)
        assert [job["id"] for job in automation("list")] == [schedule]

        created = heartbeat(*create, context=owner_context)
        job = created["id"]
        assert_summary(created, job, "active", cron, zone)
        saved = automation("inspect", job)
        assert saved["spec"]["prompt"] == prompt and saved["max_runs"] == 3, saved
        assert saved["expires_at"] - saved["created_at"] == 8 * 3600, saved

        for target_id, caller in ((job, neighbor_context), (job, context(owner, outside)),
                                  (schedule, owner_context), (job, {})):
            heartbeat("update", target_id, "--cron", edited_cron, context=caller, fail=True)
            heartbeat("delete", target_id, context=caller, fail=True)
        assert automation("inspect", schedule)["run_count"] == 0
        assert automation("inspect", job) == saved

        active = heartbeat("update", job, "--cron", edited_cron, context=owner_context)
        assert_summary(active, job, "active", edited_cron, zone)
        assert active["nextRunAt"] != created["nextRunAt"], active
        automation("pause", job)
        update = ("update", job, "--cron", paused_cron, "--timezone", paused_zone)
        keyed = {"key": "heartbeat-cli-edit", "context": owner_context}
        edited = heartbeat(*update, **keyed)
        assert_summary(edited, job, "paused", paused_cron, paused_zone)
        assert heartbeat(*update, **keyed) == edited
        persisted = automation("inspect", job)
        assert persisted["enabled"] is False and persisted["run_count"] == 0, persisted
        assert persisted["paused_at"] and persisted["max_runs"] == saved["max_runs"], persisted
        assert persisted["expires_at"] == saved["expires_at"], persisted
        assert_no_dispatch()

        daemon.restart()
        assert heartbeat(*update, **keyed) == edited
        conflict = heartbeat(
            "update", job, "--cron", edited_cron, "--timezone", paused_zone, **keyed, fail=True,
        )
        assert "different input" in conflict, conflict
        assert automation("inspect", job) == persisted
        assert_no_dispatch()

        assert heartbeat("delete", job, context=owner_context) == {"id": job, "status": "deleted"}
        assert [row["id"] for row in automation("list")] == [schedule]
        assert_no_dispatch()
        print("PASS: heartbeat CLI scope, timezone, paused edit, and replay without dispatch")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-heartbeat-cli-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
