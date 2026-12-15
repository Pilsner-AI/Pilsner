#!/usr/bin/env python3
"""Exercise the real stdio schedule tools against an isolated local daemon."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import uuid


TOOLS = {
    "list_schedules", "inspect_schedule", "pause_schedule", "resume_schedule",
    "delete_schedule", "schedule_logs", "run_schedule_once", "create_schedule",
    "update_schedule",
}
FUTURE_CRON = "0 5 1 1 *"


def exercise(binary, root):
    home, cwd, unrelated = (root / name for name in ("home", "workspace", "unregistered"))
    home.mkdir(mode=0o700)
    cwd.mkdir()
    unrelated.mkdir()
    provider = Path(__file__).resolve().parents[1] / "crates/providers/tests/provider_fixture.py"
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"codex": {"command": sys.executable, "args": [str(provider), "codex"]}},
    }))
    env = {
        "PATH": os.defpath,
        "HOME": str(root),
        "TMPDIR": str(root),
        "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
    }

    def run(path, *args, request=None, fail=False):
        result = subprocess.run(
            [path, "--home", home, *args], input=request, env=env,
            capture_output=True, text=True, timeout=30,
        )
        if fail:
            assert result.returncode != 0, (args, result.stdout)
            return result.stderr
        assert result.returncode == 0, (args, result.stderr)
        return result.stdout

    def cli(*args, fail=False):
        reply = run(binary, "--json", *args, fail=fail)
        return reply if fail else json.loads(reply)

    def automation(*args):
        return json.loads(run(binary.with_name("pilsner-automation"), "--cli", binary, *args))

    def rpc(method, params, workspace=None, caller=None, protocol="2025-06-18"):
        commands = [
            {
                "id": 1, "method": "initialize", "params": {
                    "protocolVersion": protocol, "capabilities": {},
                    "clientInfo": {"name": "schedules-fixture", "version": "1"},
                },
            },
            {"method": "notifications/initialized"},
            {"id": 2, "method": method, "params": params},
        ]
        context = []
        if workspace:
            context.extend(["--workspace-id", workspace])
        if caller:
            context.extend(["--agent-id", caller])
        stdout = run(
            binary.with_name("pilsner-mcp"), "--cli", binary, *context,
            request="".join(json.dumps({"jsonrpc": "2.0", **msg}) + "\n" for msg in commands),
        )
        replies = [json.loads(line) for line in stdout.splitlines()]
        assert [reply["id"] for reply in replies] == [1, 2], replies
        assert replies[0]["result"]["protocolVersion"] == protocol, replies[0]
        return replies[1]

    def call(name, /, *, fail=False, workspace=None, caller=None, **arguments):
        reply = rpc("tools/call", {"name": name, "arguments": arguments}, workspace, caller)
        if fail:
            assert "error" in reply or reply.get("result", {}).get("isError") is True, (
                name, arguments, reply
            )
            assert "structuredContent" not in reply.get("result", {}), reply
            return reply
        result = reply["result"]
        assert not result["isError"], (name, arguments, reply)
        data = result["structuredContent"]
        assert json.loads(result["content"][0]["text"]) == data, result
        return data

    def assert_prompt(run_receipt, expected):
        aid = "agt_" + uuid.UUID(run_receipt["agentId"]).hex
        assert cli("wait", aid)["status"] == "idle", run_receipt
        messages = [row for row in cli("logs", aid) if row["kind"] == "user_message"]
        assert len(messages) == 1 and expected in json.dumps(messages[0]), messages

    endpoint = home / "runtime/endpoint.json"
    try:
        cli("daemon", "start")
        workspace = cli("workspace", "create", cwd)["id"]
        caller = cli("rpc", "agent.create", json.dumps({
            "workspaceId": workspace, "provider": "codex", "model": "fixture/base",
        }))["id"]
        heartbeat = automation(
            "cron", "--expression", FUTURE_CRON, "--agent", caller, "--paused",
            "--name", "Existing agent private heartbeat", "--prompt", "private heartbeat",
        )["id"]
        interval = automation(
            "heartbeat", "--seconds", "86400", "--workspace", workspace, "--paused",
            "--name", "New agent interval", "--prompt", "new agent interval",
        )["id"]
        tools = rpc("tools/list", {})["result"]["tools"]
        advertised = {tool["name"]: tool for tool in tools if tool["name"] in TOOLS}
        assert advertised.keys() == TOOLS and "create_heartbeat" not in {t["name"] for t in tools}
        assert advertised["list_schedules"]["annotations"]["readOnlyHint"]
        assert advertised["delete_schedule"]["annotations"]["destructiveHint"]
        assert call("list_schedules")["schedules"][0]["id"] == interval
        assert call("inspect_schedule", id=interval)["cadence"]["type"] == "every"
        for name in TOOLS - {"list_schedules", "create_schedule"}:
            extra = {"prompt": "attempted change"} if name == "update_schedule" else {}
            call(name, id=heartbeat, fail=True, **extra)
        assert automation("inspect", heartbeat)["spec"]["prompt"] == "private heartbeat"
        assert automation("inspect", heartbeat)["run_count"] == 0
        call("inspect_schedule", id="does-not-exist", fail=True)
        call("list_schedules", includeHeartbeats=True, fail=True)
        call("run_schedule_once", id=" ", fail=True)

        common = {"prompt": "first scheduled prompt", "cron": FUTURE_CRON}
        call("create_schedule", workspace=workspace, caller=caller, fail=True, **common)
        common["archiveOnFinish"] = False
        for bad in (
            {"isolation": "worktree"}, {"archiveOnFinish": True}, {"timezone": "Fixture/Missing"},
            {"cwd": str(unrelated)}, {"provider": "codex/"}, {"maxRuns": 0},
            {"expiresIn": "gibberish"}, {"target": {"type": "agent", "agentId": caller}},
        ):
            call("create_schedule", workspace=workspace, caller=caller,
                 fail=True, **{**common, **bad})
        call("create_schedule", provider="codex", fail=True, **common)
        call("create_schedule", workspace=workspace, fail=True, **common)
        assert len(call("list_schedules")["schedules"]) == 1

        job = call(
            "create_schedule", workspace=workspace, caller=caller, name="Fixture schedule",
            timezone="America/New_York", maxRuns=2, expiresIn="2h30m", **common,
        )
        job_id = job["id"]
        assert "runs" not in job and "error" not in job and job["status"] == "active"
        assert job["target"]["type"] == "new-agent" and job["expiresAt"]
        assert job["target"]["config"]["model"] == "fixture/base"
        assert call("inspect_schedule", id=job_id) == {**job, "runs": []}
        assert call("schedule_logs", id=job_id) == {"runs": []}

        legacy = rpc("tools/call", {"name": "list_schedules"}, protocol="2024-11-05")["result"]
        assert "structuredContent" not in legacy
        assert json.loads(legacy["content"][0]["text"]) == call("list_schedules")

        call("delete_schedule", id=job_id, fail=True)
        call("update_schedule", id=job_id, prompt="cannot edit active", fail=True)
        assert call("pause_schedule", id=job_id) == {"success": True}
        paused = call("inspect_schedule", id=job_id)
        assert paused["status"] == "paused" and paused["nextRunAt"] is None
        assert call("pause_schedule", id=job_id) == {"success": True}
        call("update_schedule", id=job_id, timezone="UTC", fail=True)
        call("update_schedule", id=job_id, maxRuns=10, fail=True)
        updated = call("update_schedule", id=job_id, prompt="manual dispatch", cron="30 5 1 1 *")
        assert updated["status"] == "paused" and updated["nextRunAt"] is None
        assert updated["cadence"]["timezone"] == "America/New_York"
        assert updated["prompt"] == "manual dispatch" and updated["maxRuns"] == 2

        manual = call("run_schedule_once", id=job_id, idempotencyKey="manual-run")
        assert call("run_schedule_once", id=job_id, idempotencyKey="manual-run") == manual
        assert manual["status"] == "paused" and manual["nextRunAt"] is None
        assert manual["cadence"] == updated["cadence"]
        assert len(manual["runs"]) == 1 and manual["runs"][0]["status"] == "succeeded"
        assert_prompt(manual["runs"][0], "manual dispatch")
        assert call("resume_schedule", id=job_id) == {"success": True}
        active = call("inspect_schedule", id=job_id)
        assert active["status"] == "active" and active["nextRunAt"] is not None

        params = json.dumps({"scheduleId": job_id})
        replay_args = ("--key", "same-manual-request", "rpc", "schedule.tools.run-once", params)
        done = cli(*replay_args)
        assert done["status"] == "completed" and len(done["runs"]) == 2
        assert done["runs"][0] == manual["runs"][0]
        assert done["runs"][0]["id"] != done["runs"][1]["id"]
        assert_prompt(done["runs"][1], "manual dispatch")
        create_args = ("--key", "same-create-request", "rpc", "schedule.tools.create")
        expiry_args = {**common, "provider": "codex", "cwd": str(cwd), "expiresIn": "2h"}
        expiring = cli(*create_args, json.dumps(expiry_args))
        retried = call("create_schedule", idempotencyKey="stable-expiry", **expiry_args)

        cli("daemon", "restart")
        assert call("create_schedule", idempotencyKey="stable-expiry", **expiry_args) == retried
        call("create_schedule", idempotencyKey="stable-expiry", fail=True,
             **{**expiry_args, "expiresIn": "3h"})
        assert call("run_schedule_once", id=job_id, idempotencyKey="manual-run") == done
        assert call("pause_schedule", id=retried["id"]) == {"success": True}
        assert call("delete_schedule", id=retried["id"]) == {"success": True}
        assert cli(*create_args, json.dumps(expiry_args)) == expiring
        assert "different input" in cli(
            *create_args, json.dumps({**expiry_args, "expiresIn": "3h"}), fail=True,
        )
        assert call("pause_schedule", id=expiring["id"]) == {"success": True}
        assert call("delete_schedule", id=expiring["id"]) == {"success": True}
        assert call("inspect_schedule", id=job_id) == done
        assert call("schedule_logs", id=job_id) == {"runs": done["runs"]}
        assert cli(*replay_args) == done
        call("run_schedule_once", id=job_id, fail=True)
        call("pause_schedule", id=job_id, fail=True)
        call("resume_schedule", id=job_id, fail=True)
        assert len(call("schedule_logs", id=job_id)["runs"]) == 2
        assert call("delete_schedule", id=job_id) == {"success": True}
        call("inspect_schedule", id=job_id, fail=True)
        assert [s["id"] for s in call("list_schedules")["schedules"]] == [interval]
        assert automation("inspect", heartbeat)["run_count"] == 0
        print("PASS: schedule MCP discovery, target boundaries, lifecycle, and durable manual receipts")
    finally:
        if endpoint.exists():
            cli("daemon", "stop")
            deadline = time.monotonic() + 5
            while endpoint.exists() and time.monotonic() < deadline:
                time.sleep(0.05)
            assert not endpoint.exists(), "Fixture daemon did not stop"


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-mcp-schedule-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
