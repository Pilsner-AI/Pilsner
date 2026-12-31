#!/usr/bin/env python3
"""Exercise scoped multi-swarm admission using the real daemon and mock queue."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


class Refusal(Exception):
    pass


def call(wire, method, **fields):
    prefix = "workspace.swarm."
    request = str(uuid4())
    wire.send(prefix + method + ".request", requestId=request, **fields)
    deadline = time.monotonic() + 10
    while True:
        frame = wire._read(deadline)
        message = frame.get("message", {})
        payload = message.get("payload", {})
        if payload.get("requestId") != request:
            continue
        if message["type"] in ("rpc_error", "error"):
            raise Refusal(payload["error"])
        assert message["type"] == prefix + method + ".response", message
        return {key: value for key, value in payload.items() if key != "requestId"}


def refuse(wire, method, message, **fields):
    try:
        call(wire, method, **fields)
    except Refusal as error:
        assert message in str(error), error
        return
    raise AssertionError(f"Expected refusal: {message}")


def wait_for(read, condition, timeout=12):
    deadline = time.monotonic() + timeout
    while True:
        current = read()
        if condition(current):
            return current
        assert time.monotonic() < deadline, current
        time.sleep(0.08)


def exercise(binary, root):
    home = root / "home"
    home.mkdir(mode=0o700)
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "4", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    (home / "config.json").write_text(json.dumps({"listen": "127.0.0.1:0", "providers": {
        **{name: {"disabled": True, "probe": False} for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
        "mock": {"adapter": "mock", "probe": False, "defaultModel": "one-minute-stream",
                 "models": [{"id": "one-minute-stream", "label": "Fixture", "isDefault": True}]},
    }}))

    def cli(*args):
        return json.loads(subprocess.check_output([binary, "--home", home, "--json", *args], env=env, cwd=root, timeout=20))

    def read_db(sql, *args):
        with closing(sqlite3.connect((home / "data/pilsner.db").as_uri() + "?mode=ro", uri=True)) as db:
            return db.execute(sql, args).fetchall()

    with ExitStack() as stack:
        daemon = stack.enter_context(FixtureHost(binary, home, env))
        endpoint = daemon.start()

        def connect():
            credential = (home / "runtime/local-credential").read_text().strip()
            return Wire(endpoint["listen"], credential, str(uuid4()), extra_capabilities={"rpc_errors": True})

        wire = stack.enter_context(connect())

        def start(label, count, reservation, budget):
            cwd = root / label
            cwd.mkdir()
            workspace = cli("workspace", "create", cwd)["id"]
            nodes = []
            for index in range(count):
                name = f"{label}-{index:02}"
                agent = cli("rpc", "agent.create", json.dumps({"workspaceId": workspace, "provider": "mock",
                          "model": "one-minute-stream", "title": name}))["id"]
                nodes.append({"id": name, "title": name, "kind": "analysis", "dependsOn": [], "riskClass": "r0",
                              "topology": "local", "maxAttempts": 1, "requiredArtifacts": [], "agentId": agent,
                              "provider": "mock", "prompt": f"Check fixture {name}", "reservedCents": reservation})
            graph = {"id": "swarm_" + str(uuid4()), "workspaceId": workspace, "ownerId": "client",
                     "title": label, "createdAt": "client-time", "updatedAt": "client-time", "nodes": nodes,
                     "budget": {"wallClockSeconds": 45, "providerBudgetCents": budget, "maxParallel": 24,
                                "maxChildren": count, "maxDepth": 1}, "autoApproveThrough": 2,
                     "evaluatorRequired": False}
            swarm = call(wire, "create", definition=graph)["swarm"]["id"]
            policy = {"providerAllowlist": ["mock"], "hostAllowlist": [], "networkAllowed": False,
                      "externalDestinations": [], "requireTwoPersonR3": True}
            rev = call(wire, "policy.update", swarmId=swarm, expectedPolicyRevision=1, policy=policy)["policyRevision"]
            scope = {"swarmId": swarm, "expectedPolicyRevision": rev}
            run = call(wire, "control", **scope, action="run", idempotencyKey=str(uuid4()))["runId"]
            return {**scope, "runId": run}

        wide = start("wide", 17, 1, 100)
        narrow = start("budget", 3, 8, 16)

        def inspect(scope, client=None):
            return call(client or wire, "inspect", swarmId=scope["swarmId"], runId=scope["runId"])

        def target(scope, index, current=None):
            snapshot = current or inspect(scope)
            attempt = snapshot["attempts"][index]
            return {**scope, "expectedRunRevision": snapshot["runs"][0]["revision"], "nodeId": attempt["nodeId"],
                    "attemptId": attempt["id"], "operation": {"action": "dispatch"}, "idempotencyKey": str(uuid4())}

        def race(commands):
            barrier = threading.Barrier(len(commands), timeout=10)

            def invoke(command):
                with connect() as connection:
                    barrier.wait()
                    try:
                        return call(connection, "node", **command)
                    except Refusal as error:
                        return error

            with ThreadPoolExecutor(max_workers=len(commands)) as workers:
                return list(workers.map(invoke, commands))

        began = time.monotonic()
        identical = target(wide, 0)
        responses = race([identical] * 8)
        assert isinstance(responses[0], dict) and all(item == responses[0] for item in responses), responses
        receipt = responses[0]

        snapshot = inspect(wide)
        contested = [target(wide, index, snapshot) for index in [1, 2]]
        rivals = race(contested + [target(narrow, 0)])
        assert sum(isinstance(reply, dict) for reply in rivals[:2]) == 1 and isinstance(rivals[2], dict), rivals
        rejected = 1 if isinstance(rivals[0], Refusal) else 2
        assert "revision is stale" in str(rivals[rejected - 1]), rivals
        for index in [rejected, *range(3, 16)]:
            assert call(wire, "node", **target(wide, index))["accepted"] is True
        assert call(wire, "node", **target(narrow, 1))["accepted"] is True
        refuse(wire, "node", "no available child slot", **target(wide, 16))
        refuse(wire, "node", "provider budget is exhausted", **target(narrow, 2))

        ids = (wide["runId"], narrow["runId"])
        counts = read_db("SELECT run_id,COUNT(*),SUM(reserved_cents) FROM swarm_attempts WHERE run_id IN (?,?) AND status='running' GROUP BY run_id", *ids)
        assert {row[0]: row[1:] for row in counts} == {ids[0]: (16, 16), ids[1]: (2, 16)}, counts
        registered = "SELECT (SELECT COUNT(*) FROM operations WHERE kind='swarm_message'), COUNT(*) FROM send_outcomes WHERE state='running'"
        assert wait_for(lambda: read_db(registered), lambda rows: rows == [(18, 18)]) == [(18, 18)]
        assert len(read_db("SELECT DISTINCT agent_id FROM send_outcomes WHERE state='running'")) == 18
        print("PASS: 16 real queued agent turns in one run, 2 in another; 17th slot and 24/16 cents refused", flush=True)

        wire.close()
        wire = stack.enter_context(connect())
        assert inspect(wide)["runs"][0]["activeChildren"] == 16
        assert inspect(narrow)["runs"][0]["activeChildren"] == 2
        assert call(wire, "node", **identical) == receipt
        assert race([identical] * 6) == [receipt] * 6
        foreign = {**identical, "swarmId": narrow["swarmId"], "runId": narrow["runId"],
                   "expectedRunRevision": inspect(narrow)["runs"][0]["revision"]}
        refuse(wire, "node", "attempt does not belong to the selected node and run", **foreign)
        refuse(wire, "inspect", "run does not belong to this swarm", swarmId=wide["swarmId"], runId=narrow["runId"])
        assert read_db(registered) == [(18, 18)]
        elapsed = time.monotonic() - began
        assert elapsed < 35, "Contention exceeded its bounded window"
        print(f"PASS: exact concurrent receipt replay across reconnect; cross-run attempt and inspect refused ({elapsed:.2f}s)", flush=True)

        for scope in [wide, narrow]:
            current = inspect(scope)["runs"][0]
            assert call(wire, "control", **scope, expectedRunRevision=current["revision"],
                        action="emergencyStop", idempotencyKey=str(uuid4()))["status"] == "canceled"
        # Scheduler jobs poll their exact claims; let them request bounded stop.
        wait_for(lambda: read_db("SELECT COUNT(*) FROM send_outcomes WHERE state='running'"), lambda rows: rows == [(0,)])
        wire.close()
        endpoint = daemon.restart()
        wire = stack.enter_context(connect())
        assert call(wire, "node", **identical) == receipt
        assert all(inspect(scope)["runs"][0]["status"] == "canceled" for scope in [wide, narrow])
        assert read_db(registered) == [(18, 0)]
        print("PASS: exact cleanup and durable canceled runs across host restart without duplicate queue admissions", flush=True)


if __name__ == "__main__":
    assert os.environ.get("PILSNER_OFFLINE") == "1" and __debug__ and len(sys.argv) == 2
    with tempfile.TemporaryDirectory(prefix="swarm-contention-") as temporary:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(temporary))
