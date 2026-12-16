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

from mcp_fixture import FixtureHost


TOOLS = {
    "list_schedules", "inspect_schedule", "pause_schedule", "resume_schedule",
    "delete_schedule", "schedule_logs", "run_schedule_once", "create_schedule",
    "update_schedule",
}
FUTURE_CRON = "0 5 1 1 *"


def exercise(binary, root, *, delayed_receipt=False):
    home, cwd, unrelated = (root / name for name in ("home", "workspace", "unregistered"))
    home.mkdir(mode=0o700)
    cwd.mkdir()
    unrelated.mkdir()
    provider = Path(__file__).resolve().parents[1] / "crates/providers/tests/provider_fixture.py"
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": sys.executable, "args": [str(provider), "codex"]},
            **{name: {"disabled": True} for name in ("claude", "copilot", "opencode", "pi", "omp")},
        },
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

    mcp_cli = binary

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
            binary.with_name("pilsner-mcp"), "--cli", mcp_cli, *context,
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

    def assert_run(run_receipt, expected, *, archived, git_source=None):
        assert run_receipt["status"] == "succeeded", run_receipt
        aid = "agt_" + uuid.UUID(run_receipt["agentId"]).hex
        wid = run_receipt["workspaceId"]
        assert isinstance(wid, str) and wid and wid != workspace, run_receipt
        if not archived:
            assert cli("wait", aid)["status"] == "idle", run_receipt
        deadline = time.monotonic() + 20
        while True:
            agent = cli("agent", "inspect", aid)
            run_workspace = cli("workspace", "inspect", wid)
            assert agent["workspaceId"] == wid, (agent, run_workspace)
            if git_source is None:
                assert run_workspace["cwd"] == str(cwd), run_workspace
            else:
                path = Path(run_workspace["cwd"])
                assert path.is_relative_to(home / "worktrees") and path != git_source
                assert run_workspace["kind"] == "worktree" and run_workspace["background"]
                assert (path / "tracked").read_text() == "committed\n"
                assert not (path / "fixture.local").exists()
                assert not (path / "setup-ran").exists()
            if agent["archived"] is archived and run_workspace["archived"] is archived:
                break
            assert archived and time.monotonic() < deadline, (agent, run_workspace)
            time.sleep(0.1)

        messages = [row for row in cli("logs", aid) if row["kind"] == "user_message"]
        assert len(messages) == 1 and expected in json.dumps(messages[0]), messages
        return aid, wid

    def ids(kind):
        return {row["id"] for option in ((), ("--archived",)) for row in cli(kind, "list", *option)}

    def assert_source_active():
        assert cli("workspace", "inspect", workspace)["archived"] is False
        original_agent = cli("agent", "inspect", caller)
        assert original_agent["archived"] is False and original_agent["workspaceId"] == workspace
        assert cwd.is_dir()

    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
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
        assert advertised.keys() == TOOLS
        assert advertised["list_schedules"]["annotations"]["readOnlyHint"]
        assert advertised["delete_schedule"]["annotations"]["destructiveHint"]
        for name in ("create_schedule", "update_schedule"):
            schema = advertised[name]["inputSchema"]
            flag = schema["properties"]["archiveOnFinish"]
            assert flag["type"] == "boolean" and "const" not in flag
            assert "archiveOnFinish" not in schema["required"]
            if name == "create_schedule":
                assert flag["default"] is True
            assert schema["properties"]["isolation"]["enum"] == ["local", "worktree"]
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
        default_job = call("create_schedule", workspace=workspace, caller=caller, **common)
        assert default_job["target"]["config"]["archiveOnFinish"] is True
        assert call("delete_schedule", id=default_job["id"]) == {"success": True}
        common["archiveOnFinish"] = False
        for bad in (
            {"isolation": "worktree", "archiveOnFinish": True}, {"archiveOnFinish": None},
            {"archiveOnFinish": "true"}, {"archiveOnFinish": 1}, {"timezone": "Fixture/Missing"},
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
        assert job["target"]["config"]["archiveOnFinish"] is False
        assert call("inspect_schedule", id=job_id) == {**job, "runs": []}
        assert call("schedule_logs", id=job_id) == {"runs": []}

        legacy = rpc("tools/call", {"name": "list_schedules"}, protocol="2024-11-05")["result"]
        assert "structuredContent" not in legacy
        assert json.loads(legacy["content"][0]["text"]) == call("list_schedules")

        other = root / "other"
        other.mkdir()
        other_id = cli("workspace", "create", other)["id"]
        call("delete_schedule", id=job_id, workspace=other_id, fail=True)
        for bad in (
            {"workspace": other_id, "prompt": "wrong scope"},
            {"isolation": "worktree"}, {"isolation": "container"}, {"isolation": None},
            {"workspace": workspace, "caller": caller, "cwd": str(other)},
            {"cwd": str(unrelated)}, {"provider": "codex/x", "model": None},
            {"provider": "codex/x", "model": "y"}, {"provider": "unknown"},
            {"archiveOnFinish": None}, {"archiveOnFinish": "false"}, {"archiveOnFinish": 0},
            {"mode": "invalid-unconfigured-mode"},
            {"maxRuns": 0}, {"expiresIn": "1h", "clearExpires": True},
            {"expiresIn": "0"}, {"every": "7m"}, {"every": "1h", "cron": FUTURE_CRON},
        ):
            call("update_schedule", id=job_id, fail=True, **bad)
        assert call("inspect_schedule", id=job_id) == {**job, "runs": []}

        limits = call(
            "update_schedule", id=job_id, workspace=workspace, caller=caller,
            name=None, prompt="updated while active", maxRuns=None, clearExpires=True,
            provider="codex/fixture/edited", model="fixture/edited", mode=None, archiveOnFinish=False,
        )
        assert limits["status"] == "active" and limits["nextRunAt"] == job["nextRunAt"]
        assert limits["name"] is None and limits["expiresAt"] is None and limits["maxRuns"] is None
        assert limits["target"]["config"]["model"] == "fixture/edited"
        assert limits["prompt"] == "updated while active" and limits["runs"] == []

        new_deadline = call(
            "update_schedule", id=job_id, cron="30 5 1 1 *", model=None, maxRuns=2,
        )
        assert new_deadline["nextRunAt"] != limits["nextRunAt"]
        assert new_deadline["cadence"]["timezone"] == "America/New_York"
        assert "model" not in new_deadline["target"]["config"]
        assert call("pause_schedule", id=job_id) == {"success": True}
        converted = call("update_schedule", id=job_id, every="10m", cron="   ")
        assert converted["cadence"] == {
            "type": "cron", "expression": "*/10 * * * *", "timezone": "America/New_York",
        }
        call("update_schedule", id=job_id, every="7m", fail=True)
        paused = call("inspect_schedule", id=job_id)
        assert paused == converted
        assert paused["status"] == "paused" and paused["nextRunAt"] is None
        assert call("pause_schedule", id=job_id) == {"success": True}
        call("update_schedule", id=job_id, timezone="UTC", fail=True)
        updated = call("update_schedule", id=job_id, prompt="manual dispatch")
        assert updated["status"] == "paused" and updated["nextRunAt"] is None
        assert updated["cadence"]["timezone"] == "America/New_York"
        assert updated["prompt"] == "manual dispatch" and updated["maxRuns"] == 2

        original_agents = ids("agent")
        original_workspaces = ids("workspace")
        manual = call("run_schedule_once", id=job_id, idempotencyKey="manual-run")
        assert call("run_schedule_once", id=job_id, idempotencyKey="manual-run") == manual
        assert manual["status"] == "paused" and manual["nextRunAt"] is None
        assert manual["cadence"] == updated["cadence"]
        assert len(manual["runs"]) == 1 and manual["runs"][0]["status"] == "succeeded"
        retained = assert_run(manual["runs"][0], "manual dispatch", archived=False)
        assert_source_active()
        archive_edit = {"id": job_id, "archiveOnFinish": True, "idempotencyKey": "archive-edit"}
        archive_enabled = call("update_schedule", **archive_edit)
        assert archive_enabled["target"]["config"]["archiveOnFinish"] is True
        assert archive_enabled["runs"] == manual["runs"]
        assert call("update_schedule", **archive_edit) == archive_enabled
        call("update_schedule", fail=True, **{**archive_edit, "archiveOnFinish": False})
        assert call("resume_schedule", id=job_id) == {"success": True}
        active = call("inspect_schedule", id=job_id)
        assert active["status"] == "active" and active["nextRunAt"] is not None

        params = json.dumps({"scheduleId": job_id})
        replay_args = ("--key", "same-manual-request", "rpc", "schedule.tools.run-once", params)
        done = cli(*replay_args)
        assert done["status"] == "completed" and len(done["runs"]) == 2
        assert done["runs"][0] == manual["runs"][0]
        assert done["runs"][0]["id"] != done["runs"][1]["id"]
        archived = assert_run(done["runs"][1], "manual dispatch", archived=True)
        assert archived[0] != retained[0] and archived[1] != retained[1]
        assert_source_active()
        assert assert_run(done["runs"][0], "manual dispatch", archived=False) == retained
        assert ids("agent") == original_agents | {retained[0], archived[0]}
        assert ids("workspace") == original_workspaces | {retained[1], archived[1]}
        create_args = ("--key", "same-create-request", "rpc", "schedule.tools.create")
        expiry_args = {**common, "provider": "codex", "cwd": str(cwd), "expiresIn": "2h"}
        expiring = cli(*create_args, json.dumps(expiry_args))
        retried = call("create_schedule", idempotencyKey="stable-expiry", **expiry_args)

        edit_args = {"id": retried["id"], "expiresIn": "3h", "idempotencyKey": "expiry-edit"}
        edited = call("update_schedule", **edit_args)
        assert edited["expiresAt"] > retried["expiresAt"]
        assert edited["nextRunAt"] == retried["nextRunAt"]

        archive_args = {
            **common, "archiveOnFinish": True, "provider": "codex", "cwd": str(cwd),
            "prompt": "archive from creation", "idempotencyKey": "archive-create", "maxRuns": 1,
        }
        archive_job = call("create_schedule", **archive_args)
        assert archive_job["target"]["config"]["archiveOnFinish"] is True
        archive_run_args = {"id": archive_job["id"], "idempotencyKey": "archive-run"}
        archive_run = call("run_schedule_once", **archive_run_args)
        assert len(archive_run["runs"]) == 1
        archived_from_creation = assert_run(archive_run["runs"][0], "archive from creation", archived=True)

        daemon.restart()
        assert call("run_schedule_once", **archive_run_args) == archive_run
        assert assert_run(archive_run["runs"][0], "archive from creation", archived=True) == archived_from_creation
        assert assert_run(done["runs"][0], "manual dispatch", archived=False) == retained
        assert assert_run(done["runs"][1], "manual dispatch", archived=True) == archived
        assert_source_active()
        assert ids("agent") == original_agents | {retained[0], archived[0], archived_from_creation[0]}
        assert ids("workspace") == original_workspaces | {retained[1], archived[1], archived_from_creation[1]}
        assert call("delete_schedule", id=archive_job["id"]) == {"success": True}
        assert call("update_schedule", **edit_args) == edited
        call("update_schedule", fail=True, **{**edit_args, "expiresIn": "4h"})
        assert call("inspect_schedule", id=retried["id"]) == edited
        assert call("create_schedule", idempotencyKey="stable-expiry", **expiry_args) == {
            key: val for key, val in edited.items() if key != "runs"
        }
        call("create_schedule", idempotencyKey="stable-expiry", fail=True,
             **{**expiry_args, "expiresIn": "3h"})
        assert call("run_schedule_once", id=job_id, idempotencyKey="manual-run") == done
        assert call("delete_schedule", id=retried["id"], workspace=workspace) == {"success": True}
        call("inspect_schedule", id=retried["id"], fail=True)
        moved = call("update_schedule", id=expiring["id"], cwd=str(other))
        assert moved["target"]["config"]["cwd"] == str(other)
        assert moved["nextRunAt"] == expiring["nextRunAt"]
        call("delete_schedule", id=expiring["id"], workspace=workspace, fail=True)
        assert cli(*create_args, json.dumps(expiry_args)) == {
            key: val for key, val in moved.items() if key != "runs"
        }
        assert "different input" in cli(
            *create_args, json.dumps({**expiry_args, "expiresIn": "3h"}), fail=True,
        )
        assert call("delete_schedule", id=expiring["id"], workspace=other_id) == {"success": True}
        assert call("inspect_schedule", id=job_id) == done
        assert call("schedule_logs", id=job_id) == {"runs": done["runs"]}
        assert cli(*replay_args) == done
        call("run_schedule_once", id=job_id, fail=True)
        call("pause_schedule", id=job_id, fail=True)
        call("resume_schedule", id=job_id, fail=True)
        assert len(call("schedule_logs", id=job_id)["runs"]) == 2
        assert call("delete_schedule", id=job_id) == {"success": True}
        call("inspect_schedule", id=job_id, fail=True)
        legacy_interval = call("update_schedule", id=interval, every="2h", cron=" ")
        assert legacy_interval["status"] == "paused"
        assert legacy_interval["cadence"]["expression"] == "0 */2 * * *"
        assert [s["id"] for s in call("list_schedules")["schedules"]] == [interval]
        assert automation("inspect", heartbeat)["run_count"] == 0
        repo = root / "git-source"
        repo.mkdir()
        def git(*args, path=repo):
            return subprocess.check_output(["git", "-C", path, *args], env=env,
                                           text=True, timeout=30).strip()

        git("init", "-b", "main")
        (repo / "tracked").write_text("committed\n")
        (repo / "paseo.json").write_text(json.dumps({"worktree": {"setup": "touch setup-ran"}}))
        (repo / ".gitignore").write_text("/fixture.local\n")
        (repo / ".worktreeinclude").write_text("fixture.local\n")
        git("add", ".")
        git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
            "commit", "-m", "base")
        (repo / "tracked").write_text("uncommitted edit\n")
        (repo / "fixture.local").write_text("source only\n")
        parent = cli("workspace", "create", repo)
        source_id = parent["id"]
        isolated = call("create_schedule", provider="codex", workspace=source_id,
                        isolation="worktree", **common)
        assert isolated["target"]["config"]["isolation"] == "worktree"
        isolated_id = isolated["id"]
        if delayed_receipt:
            # Delay the first real receipt past the ordinary 10-second CLI
            # budget. The host has already committed the worktree at this point.
            mcp_cli = root / "delayed-cli"
            mcp_cli.write_text(
                f"#!{sys.executable}\n"
                "import subprocess, sys, time\n"
                f"reply = subprocess.check_output([{str(binary)!r}, *sys.argv[1:]])\n"
                "time.sleep(11)\n"
                "sys.stdout.buffer.write(reply)\n"
            )
            mcp_cli.chmod(0o700)
        first = call("run_schedule_once", id=isolated_id, idempotencyKey="git-retain")
        mcp_cli = binary
        _, kept = assert_run(first["runs"][0], common["prompt"], archived=False, git_source=repo)
        kept_path = Path(cli("workspace", "inspect", kept)["cwd"])
        (kept_path / "retained").write_text("user changes")
        update = call("update_schedule", id=isolated_id, isolation="local")
        assert update["target"]["config"]["isolation"] == "local"
        call("update_schedule", id=isolated_id, isolation="worktree", archiveOnFinish=True)
        second = automation("run-once", isolated_id)
        assert second["status"] == "accepted"
        latest = call("schedule_logs", id=isolated_id)["runs"]
        assert len(latest) == 2 and latest[0] == first["runs"][0]
        _, archived_id = assert_run(latest[1], common["prompt"], archived=True, git_source=repo)
        archived_path = Path(cli("workspace", "inspect", archived_id)["cwd"])
        assert archived_id != kept and archived_path != kept_path
        branches = git("branch", "--list", "schedule-*").splitlines()
        assert len(branches) == 2 and git("branch", "--show-current") == "main"
        daemon.restart()
        replayed = call("run_schedule_once", id=isolated_id, idempotencyKey="git-retain")
        assert replayed["runs"] == latest
        assert git("branch", "--list", "schedule-*").splitlines() == branches
        assert (kept_path / "retained").read_text() == "user changes"
        assert (repo / "tracked").read_text() == "uncommitted edit\n"
        assert (archived_path / "tracked").read_text() == "committed\n"
        assert not cli("workspace", "inspect", source_id)["archived"]
        assert call("delete_schedule", id=isolated_id) == {"success": True}
        print("PASS: schedule MCP scope, edits, durable receipts, local and Git checkout archival")


if __name__ == "__main__":
    if len(sys.argv) < 2 or sys.argv[2:] not in ([], ["--delayed-receipt"]):
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner [--delayed-receipt]")
    with tempfile.TemporaryDirectory(prefix="pilsner-mcp-schedule-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory), delayed_receipt=len(sys.argv) == 3)
