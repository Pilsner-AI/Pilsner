#!/usr/bin/env python3
"""Verify confirmed project retirement on a disposable local host."""

from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire
from service_journey import stop_owned_worker


@contextmanager
def fixture(binary, home, env):
    record = home / "runtime/worker.json"
    record.parent.mkdir(mode=0o700)
    subprocess.run([binary.with_name("pilsner-terminal-worker"), "--launch",
                    "--record", record], check=True, env=env, timeout=15)
    try:
        with FixtureHost(binary, home, env) as host:
            yield host
    finally:
        stop_owned_worker(record)


def exercise(binary, root):
    home, checkout, other = (root / name for name in ("home", "checkout", "other"))
    for directory in (home, checkout, other):
        directory.mkdir(mode=0o700)
    files = {checkout / "keep.txt": b"original checkout bytes\n",
             other / "keep.txt": b"unrelated checkout bytes\n"}
    for path, data in files.items():
        path.write_bytes(data)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"mock": {"adapter": "mock", "probe": False}},
    }))
    env = {"HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}

    def rpc(method, **args):
        result = subprocess.run([binary, "--home", home, "--json", "rpc", method, json.dumps(args)],
                                env=env, capture_output=True, text=True, check=True, timeout=20)
        return json.loads(result.stdout)

    def wait_running(agent):
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            if rpc("agent.get", id=agent)["status"] == "running":
                return
            time.sleep(0.05)
        raise AssertionError("synthetic turn did not start")

    with fixture(binary, home, env) as host:
        endpoint = host.start()
        workspace = rpc("workspace.create", cwd=str(checkout))
        other_workspace = rpc("workspace.create", cwd=str(other))
        agent = rpc("agent.create", workspaceId=workspace["id"], provider="mock",
                    model="one-minute-stream", prompt="Hold the confirmed turn")["id"]
        untouched_agent = rpc("agent.create", workspaceId=other_workspace["id"], provider="mock",
                              model="one-minute-stream", prompt="Hold the unrelated turn")["id"]
        wait_running(agent)
        wait_running(untouched_agent)
        project = workspace["projectId"]
        token = (home / "runtime/local-credential").read_text().strip()
        with Wire(endpoint["listen"], token, "project-retirement-fixture") as wire:
            def call(kind, response, **fields):
                request_id = uuid4().hex
                wire.send(kind, requestId=request_id, **fields)
                return wire.receive(response, request_id, timeout=30)

            def remove(plan, key):
                return call("project.remove.request", "project.remove.response",
                            projectId=project, plan=plan, idempotencyKey=key)

            def terminal_for(row, cwd):
                result = call("create_terminal_request", "create_terminal_response",
                              workspaceId=row["id"], cwd=str(cwd),
                              command="/bin/sleep", args=["90"])
                assert result["error"] is None, result
                return result["terminal"]["id"]

            def active_terminals():
                rows = call("list_terminals_request", "list_terminals_response")["terminals"]
                return {row["id"] for row in rows}

            terminal = terminal_for(workspace, checkout)
            unrelated_terminal = terminal_for(other_workspace, other)
            plan = call("project.remove.preview.request", "project.remove.preview.response",
                        projectId=project)["plan"]
            assert plan["workspaces"] == [workspace["id"]]
            assert plan["agents"] == [agent] and plan["running"][0][0] == agent
            assert plan["terminals"] == [terminal]
            forged = {**plan, "agents": [untouched_agent]}
            assert remove(forged, uuid4().hex)["accepted"] is False
            stale = {**plan, "running": [[agent, "unconfirmed-turn"]]}
            assert remove(stale, uuid4().hex)["accepted"] is False
            forged_terminal = {**plan, "terminals": [unrelated_terminal]}
            assert remove(forged_terminal, uuid4().hex)["accepted"] is False
            new_terminal = terminal_for(workspace, checkout)
            assert remove(plan, uuid4().hex)["accepted"] is False
            assert active_terminals() == {terminal, new_terminal, unrelated_terminal}
            assert rpc("agent.get", id=agent)["status"] == "running"
            assert rpc("agent.get", id=untouched_agent)["status"] == "running"
            plan = call("project.remove.preview.request", "project.remove.preview.response",
                        projectId=project)["plan"]
            assert plan["terminals"] == sorted([terminal, new_terminal])
            key = uuid4().hex
            removed = remove(plan, key)
            assert removed["accepted"] and removed["removedWorkspaceIds"] == [workspace["id"]], removed
            assert rpc("agent.get", id=agent)["archived"]
            assert rpc("agent.get", id=untouched_agent)["status"] == "running"
            assert active_terminals() == {unrelated_terminal}
            rejected = call("create_terminal_request", "error", workspaceId=workspace["id"],
                            cwd=str(checkout), command="/bin/sleep", args=["90"])
            assert "workspace archived" in rejected["error"], rejected
            assert [row["id"] for row in rpc("project.list")] == [other_workspace["projectId"]]
            assert remove(forged, key)["accepted"] is False
            assert remove(plan, key)["accepted"] is True
            assert rpc("workspace.restore", id=workspace["id"])["archived"] is False
            assert rpc("agent.get", id=agent)["archived"] is False
            assert {row["id"] for row in rpc("project.list")} == {project, other_workspace["projectId"]}
            assert remove(plan, key)["accepted"] is True
            assert rpc("agent.get", id=agent)["archived"] is False
    assert all(path.read_bytes() == data for path, data in files.items())
    print("PASS: scoped project preview, stale and forged plan refusal, terminal admission, "
          "exact replay, restoration and retained files")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-project-retirement-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
