#!/usr/bin/env python3
"""Exercise workspace heartbeat badges through the real, disposable daemon."""
import json
import os
from datetime import datetime, timedelta, timezone
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


def request(wire, kind, **fields):
    request_id = str(uuid4())
    wire.send(kind + "_request", requestId=request_id, **fields)
    return wire.receive(kind + "_response", request_id, timeout=15)


def counts(rows, expected):
    assert {row["id"]: row["heartbeatCount"] for row in rows} == expected, rows
    assert all(row["status"] == "done" for row in rows), rows


def exercise(binary, root):
    home = root / "home"
    home.mkdir(mode=0o700)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            name: {"disabled": True, "probe": False}
            for name in ("codex", "claude", "copilot", "omp", "opencode", "pi")
        },
    }))
    env = {
        "HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
    }

    def rpc(method, **fields):
        result = subprocess.run(
            [binary, "--home", home, "--json", "rpc", method, json.dumps(fields)],
            cwd=root, env=env, capture_output=True, text=True, timeout=30,
        )
        assert result.returncode == 0, (method, result.stderr)
        return json.loads(result.stdout)

    def workspace(label, *, background=False):
        path = root / label
        path.mkdir()
        return rpc("workspace.create", cwd=str(path), background=background)["id"]

    def agent(workspace_id, *, background=False):
        return rpc("agent.create", workspaceId=workspace_id, provider="codex", background=background)["id"]

    def connect(endpoint):
        token = (home / "runtime/local-credential").read_text().strip()
        return Wire(endpoint["listen"], token, str(uuid4()))

    future = datetime.now(timezone.utc) + timedelta(days=30)

    def create_heartbeat(workspace_id, agent_id, name="Fixture heartbeat"):
        return rpc("schedule.tools.create-heartbeat", workspaceId=workspace_id,
                   callerAgentId=agent_id, name=name, prompt="Do not run",
                   cron=f"{future.minute} {future.hour} {future.day} {future.month} *", timezone="UTC")["id"]

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        first, second = workspace("first"), workspace("second")
        background = workspace("background", background=True)
        owner, peer, elsewhere = agent(first), agent(first), agent(second)
        hidden, archived = agent(first, background=True), agent(first)
        background_owner = agent(background)

        first_job = create_heartbeat(first, owner)
        peer_job = create_heartbeat(first, peer)
        create_heartbeat(first, hidden)
        create_heartbeat(first, archived)
        create_heartbeat(second, elsewhere)
        create_heartbeat(background, background_owner)
        assert rpc("agent.archive", id=archived)["archived"] is True

        with connect(endpoint) as watcher, connect(endpoint) as control:
            counts(request(control, "fetch_workspaces")["entries"], {first: 2, second: 1})
            counts(request(control, "fetch_workspaces", includeBackground=True)["entries"],
                   {first: 2, second: 1, background: 1})
            counts([request(control, "fetch_workspace", workspaceId=first)["workspace"]], {first: 2})
            snapshot = request(watcher, "fetch_workspaces", sync={}, subscribe={})
            assert snapshot["subscriptionId"]
            counts(snapshot["entries"], {first: 2, second: 1})
            sync = snapshot["sync"]
            seq = sync["headSeq"]

            def update(workspace_id, count):
                nonlocal seq
                change = watcher.receive("workspace_update", timeout=15)
                assert change["subscriptionId"] == snapshot["subscriptionId"], change
                assert change["generation"] == sync["generation"] and change["seq"] > seq, change
                seq = change["seq"]
                if count is None:
                    assert change["kind"] == "remove" and change["id"] == workspace_id, change
                else:
                    assert change["kind"] == "upsert", change
                    counts([change["workspace"]], {workspace_id: count})

            extra = create_heartbeat(first, owner, "Second fixture heartbeat")
            assert extra != first_job
            update(first, 3)
            assert rpc("schedule.tools.delete-heartbeat", workspaceId=first,
                       callerAgentId=owner, scheduleId=first_job)["success"]
            update(first, 2)
            assert rpc("schedule.tools.delete-heartbeat", workspaceId=first,
                       callerAgentId=owner, scheduleId=extra)["success"]
            update(first, 1)
            for action, expected in (("pause", 0), ("resume", 1)):
                method = "schedule/" + action
                request_id = str(uuid4())
                control.send(method, requestId=request_id, scheduleId=peer_job)
                reply = control.receive(method + "/response", request_id, timeout=15)
                assert reply["error"] is None, reply
                update(first, expected)
            assert rpc("workspace.archive", id=second)["archived"] is True
            update(second, None)

            cursor = {"generation": sync["generation"], "afterSeq": sync["headSeq"]}
            delta = request(control, "fetch_workspaces", sync=cursor)
            counts(delta["entries"], {first: 1})
            assert delta["sync"]["mode"] == "changes"
            assert delta["sync"]["removals"] == [{"id": second, "seq": seq}]

        endpoint = host.restart()
        with connect(endpoint) as control:
            counts(request(control, "fetch_workspaces", sync={}, includeBackground=True)["entries"],
                   {first: 1, background: 1})
            counts([request(control, "fetch_workspace", workspaceId=first)["workspace"]], {first: 1})
            result = request(control, "fetch_workspace", workspaceId=second)
            assert result["workspace"] is None, result
    print("PASS: workspace heartbeat counts in fresh lists, fetch, sequenced snapshots and updates, and after restart")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-workspace-heartbeats-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
