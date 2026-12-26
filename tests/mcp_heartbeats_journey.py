#!/usr/bin/env python3
"""Exercise agent-scoped MCP heartbeats with a synthetic local provider."""

from concurrent.futures import ThreadPoolExecutor
from datetime import datetime
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import uuid

from mcp_fixture import FixtureHost


FUTURE_CRON = "0 5 1 1 *"


def exercise(binary, root):
    home, cwd, other = (root / name for name in ("home", "workspace", "other"))
    home.mkdir(mode=0o700)
    cwd.mkdir()
    other.mkdir()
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
                    "clientInfo": {"name": "heartbeats-fixture", "version": "1"},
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

    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
        workspace = cli("workspace", "create", cwd)["id"]
        outside = cli("workspace", "create", other)["id"]

        def create_agent():
            return cli("rpc", "agent.create", json.dumps({
                "workspaceId": workspace, "provider": "codex", "model": "fixture/base",
            }))["id"]

        caller, neighbor = create_agent(), create_agent()
        launch = {"workspace": workspace, "caller": caller}
        regular = automation(
            "cron", "--expression", FUTURE_CRON, "--workspace", workspace,
            "--provider", "codex", "--paused", "--name", "Patrol", "--prompt", "regular",
        )["id"]
        advertised = {tool["name"]: tool for tool in rpc("tools/list", {})["result"]["tools"]}
        create = advertised["create_heartbeat"]
        delete = advertised["delete_heartbeat"]
        assert set(create["inputSchema"]["required"]) == {"prompt", "cron"}
        assert set(create["inputSchema"]["properties"]) == {
            "prompt", "cron", "name", "maxRuns", "timezone", "expiresIn", "idempotencyKey",
        }
        assert set(delete["inputSchema"]["properties"]) == {"id"}
        assert delete["annotations"]["destructiveHint"]
        common = {"prompt": "heartbeat received", "cron": FUTURE_CRON}

        for bad in (
            {}, {"workspace": workspace}, {"caller": caller},
            {"workspace": outside, "caller": caller},
            {"workspace": workspace, "caller": caller[:16]},
            {"workspace": workspace, "caller": "agt_" + "0" * 32},
        ):
            call("create_heartbeat", **bad, **common, fail=True)
        for bad in (
            {"agentId": neighbor}, {"callerAgentId": neighbor}, {"workspaceId": outside},
            {"target": {"type": "new-agent"}}, {"every": "1m"},
            {"cron": "0 0 0 1 1 *"}, {"timezone": "Fixture/Missing"},
            {"prompt": " "}, {"prompt": "p" * 32769}, {"maxRuns": 0},
            {"maxRuns": 1000001}, {"expiresIn": "0"}, {"expiresIn": "9" * 30},
        ):
            call("create_heartbeat", **launch, **{**common, **bad}, fail=True)
        assert [job["id"] for job in automation("list")] == [regular]

        job = call(
            "create_heartbeat", **launch, **common, name=" Patrol ",
            timezone="America/New_York", maxRuns=3, expiresIn="1h30m",
        )
        assert job["status"] == "active" and job["nextRunAt"]
        assert job["target"] == {"type": "agent", "agentId": str(uuid.UUID(caller[4:]))}
        assert job["name"] == "Patrol" and job["maxRuns"] == 3 and "runs" not in job
        assert (datetime.fromisoformat(job["expiresAt"]) -
                datetime.fromisoformat(job["createdAt"])).total_seconds() == 5400
        job_id = job["id"]
        receipt = automation("run-once", job_id)
        assert receipt["status"] == "accepted", receipt
        assert cli("wait", caller)["status"] == "idle"
        rows = cli("logs", caller)
        markers = [row["data"] for row in rows
                   if row["kind"] == "tool_call" and row["data"]["name"] == "heartbeat"]
        assert len(markers) == 1, rows
        assert markers[0]["detail"]["label"] == job["name"], markers
        assert not any(row["kind"] == "user_message" for row in rows), rows
        # The synthetic Codex provider echoes the exact prompt it received.
        reply = "".join(row["data"]["text"] for row in rows
                        if row["kind"] == "text_delta"
                        and row["data"]["turnId"] == markers[0]["turnId"])
        assert reply == common["prompt"], (reply, markers)

        updated = call(
            "create_heartbeat", **launch, **{**common, "prompt": "updated heartbeat"},
            name=job["name"],
        )
        assert updated["id"] == job_id and updated["createdAt"] == job["createdAt"]
        assert updated["cadence"] == job["cadence"] and updated["pausedAt"] is None
        assert updated["lastRunAt"] and updated["maxRuns"] is None and updated["expiresAt"] is None
        assert automation("inspect", job_id)["run_count"] == 1

        same_name_other_caller = call(
            "create_heartbeat", workspace=workspace, caller=neighbor, name=job["name"], **common,
        )
        assert same_name_other_caller["id"] != job_id
        unnamed = [call("create_heartbeat", **launch, **common, name="  ") for _ in range(2)]
        assert unnamed[0]["id"] != unnamed[1]["id"]
        assert all(row["name"] is None and "timezone" not in row["cadence"] for row in unnamed)

        def parallel_create(_):
            return call("create_heartbeat", **launch, **common, name="Parallel")
        with ThreadPoolExecutor(max_workers=2) as pool:
            parallel = list(pool.map(parallel_create, range(2)))
        assert parallel[0]["id"] == parallel[1]["id"]

        assert [row["id"] for row in call("list_schedules")["schedules"]] == [regular]
        call("inspect_schedule", id=job_id, fail=True)
        call("run_schedule_once", id=job_id, fail=True)
        call("delete_schedule", id=job_id, fail=True)
        call("delete_heartbeat", **launch, id=regular, fail=True)
        call("delete_heartbeat", workspace=workspace, caller=neighbor, id=job_id, fail=True)
        call("delete_heartbeat", id=job_id, fail=True)
        call("delete_heartbeat", **launch, id=job_id, callerAgentId=neighbor, fail=True)
        assert automation("inspect", job_id)["enabled"]
        assert call("delete_heartbeat", **launch, id=job_id) == {"success": True}
        call("delete_heartbeat", **launch, id=job_id, fail=True)

        retry_call = ("--key", "heartbeat-retry", "rpc", "schedule.tools.create-heartbeat")
        retry_params = {
            **common, "name": "Retry", "workspaceId": workspace, "callerAgentId": caller,
            "expiresIn": "2h", "maxRuns": 1,
        }
        first = cli(*retry_call, json.dumps(retry_params))
        keyed = {**common, "idempotencyKey": "heartbeat-stdio", "expiresIn": "3h"}
        created = call("create_heartbeat", **launch, **keyed)
        daemon.restart()
        assert call("create_heartbeat", **launch, **keyed) == created
        call("create_heartbeat", **launch, **{**keyed, "expiresIn": "4h"}, fail=True)
        assert call("delete_heartbeat", **launch, id=created["id"]) == {"success": True}
        call("create_heartbeat", **launch, **keyed, fail=True)
        assert cli(*retry_call, json.dumps(retry_params)) == first
        for changed in ({"expiresIn": "3h"}, {"callerAgentId": neighbor}):
            assert "different input" in cli(
                *retry_call, json.dumps({**retry_params, **changed}), fail=True,
            )
        assert call("delete_heartbeat", **launch, id=first["id"]) == {"success": True}
        assert "unknown schedule ID" in cli(*retry_call, json.dumps(retry_params), fail=True)

        call("archive_agent", agentId=neighbor)
        call("create_heartbeat", workspace=workspace, caller=neighbor, **common, fail=True)
        call("delete_heartbeat", workspace=workspace, caller=neighbor,
             id=same_name_other_caller["id"], fail=True)
        print("PASS: heartbeat MCP discovery, ownership, dispatch, atomic refresh, and durable expiry")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-mcp-heartbeat-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
