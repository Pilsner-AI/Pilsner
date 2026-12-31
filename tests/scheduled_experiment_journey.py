#!/usr/bin/env python3
"""Exercise manual and real scheduler dispatch on disposable loopback hosts."""
from contextlib import ExitStack, closing
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from daemon_password_journey import PasswordWire
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


def exercise(binary, root):
    home, repo = root / "host", root / "repo"
    home.mkdir(mode=0o700)
    repo.mkdir()
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    (repo / "README.md").write_text("scheduled input\n")
    for args in [("init", "-q"), ("add", "README.md"), ("-c", "user.name=Fixture", "-c",
                 "user.email=fixture@example.invalid", "commit", "-qm", "Fixture")]:
        subprocess.run(["git", *args], cwd=repo, env=env, check=True, timeout=5)
    password = root / "password"
    password.touch(mode=0o600)
    password.write_text("fixture-observer-password\n")
    (home / "config.json").write_text(json.dumps({"listen": "127.0.0.1:0", "passwordFile": str(password),
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")}}))

    def wait_for(read, wanted, seconds=15):
        deadline = time.monotonic() + seconds
        while True:
            value = read()
            if wanted(value):
                return value
            assert time.monotonic() < deadline, value
            time.sleep(0.1)

    with ExitStack() as stack:
        daemon = stack.enter_context(FixtureHost(binary, home, env))
        endpoint = daemon.start()
        workspace = json.loads(subprocess.check_output([binary, "--home", home, "--json", "workspace", "create", repo],
                                                       cwd=repo, env=env, timeout=10))["id"]

        def owner_connection():
            credential = (home / "runtime/local-credential").read_text().strip()
            return stack.enter_context(Wire(endpoint["listen"], credential, str(uuid4())))

        owner = owner_connection()
        assert owner.server_info["features"]["experimentSchedules"] is True
        guest = stack.enter_context(PasswordWire(endpoint["listen"], password.read_text().strip()))

        def call(kind, request_id=None, wire=None, **fields):
            wire = wire or owner
            key = request_id or str(uuid4())
            wire.send(kind, requestId=key, **fields)
            result = wire.receive(kind + "/response" if kind.startswith("schedule/")
                                  else kind.removesuffix(".request") + ".response", key, timeout=10)
            return result

        definition = {"id": "exp_" + str(uuid4()), "workspaceId": workspace, "ownerId": "fixture",
                      "title": "Scheduled byte measurement", "objective": "Measure committed bytes", "hypothesis": "",
                      "baselineCommit": "HEAD", "targetHostId": endpoint["serverId"], "topology": "local",
                      "allowedPaths": ["README.md"], "allowedCommands": ["pilsner:source-bytes"], "providerAllowlist": [],
                      "budget": {"wallClockSeconds": 10, "providerBudgetCents": 0, "computeSeconds": 10,
                                 "maxAttempts": 2, "maxArtifactBytes": 65536},
                      "evaluator": {"command": "pilsner:source-bytes", "metricName": "bytes", "direction": "lowerIsBetter",
                                    "targetValue": None, "tolerance": None, "version": "v1", "protectedPaths": []},
                      "createdAt": "2026-12-29T00:00:00Z", "updatedAt": "2026-12-29T00:00:00Z"}
        saved = call("workspace.experiment.create.request", definition=definition)["experiment"]
        target = {"type": "experiment", "experimentId": saved["id"], "workspaceId": workspace, "targetHostId": endpoint["serverId"]}
        create = {"name": "Bound recurrence", "cadence": {"type": "every", "everyMs": 60000},
                  "maxRuns": 2, "target": target}
        for changes in ({"target": {**target, "targetHostId": "wrong-host"}},
                        {"target": {**target, "workspaceId": "wrong-workspace"}},
                        {"prompt": "do something"}, {"maxRuns": 33},
                        {"cadence": {"type": "every", "everyMs": 1000}}):
            assert call("schedule/create", **{**create, **changes})["error"]
        assert call("schedule/create", wire=guest, **create)["error"]
        schedule = call("schedule/create", **create)["schedule"]
        assert schedule["target"] == target and schedule["prompt"] == "" and schedule["maxRuns"] == 2
        schedule_id = schedule["id"]
        assert not call("schedule/list", wire=guest)["schedules"]
        assert call("schedule/run-once", wire=guest, scheduleId=schedule_id)["error"]

        def inspect():
            return call("workspace.experiment.inspect.request", experimentId=saved["id"])

        def logs():
            return call("schedule/logs", scheduleId=schedule_id)["runs"]

        manual = str(uuid4())
        for action in ("archive", "restore"):
            subprocess.run([binary, "--home", home, "--json", "workspace", action, workspace],
                           cwd=repo, env=env, check=True, timeout=10, capture_output=True)
            if action == "archive":
                refused = call("schedule/run-once", request_id=manual, scheduleId=schedule_id)
                assert "workspace is archived" in refused["error"], refused
                assert not logs()
        # Measure the new candidate while retaining the original baseline.
        new_content = "different committed content\n"
        (repo / "README.md").write_text(new_content)
        for args in [("add", "README.md"), ("-c", "user.name=Fixture", "-c",
                     "user.email=fixture@example.invalid", "commit", "-qm", "Change HEAD")]:
            subprocess.run(["git", *args], cwd=repo, env=env, check=True, timeout=5)
        for _ in range(2):
            reply = call("schedule/run-once", request_id=manual, scheduleId=schedule_id)
            assert reply["error"] is None, reply
        first = wait_for(inspect, lambda s: bool(s["metrics"]))
        assert len(first["runs"]) == len(first["attempts"]) == 1
        assert first["metrics"][0]["value"] == str(len(new_content.encode()))
        assert first["runs"][0]["baselineCommit"] == saved["baselineCommit"]
        assert first["attempts"][0]["candidateRevision"] != saved["baselineCommit"]
        receipt, = logs()
        assert receipt["experimentRunId"] == first["runs"][0]["id"] and receipt["agentId"] is None
        assert receipt["experimentRunId"] == "exprun_schedule_" + hashlib.sha256(receipt["id"].encode()).hexdigest()
        owner.close()
        endpoint = daemon.restart()
        owner = owner_connection()
        call("schedule/run-once", request_id=manual, scheduleId=schedule_id)
        assert len(inspect()["runs"]) == len(logs()) == 1
        call("workspace.experiment.decision.request", runId=receipt["experimentRunId"], decision="keep",
             reason="Retain the fixture measurement", idempotencyKey=str(uuid4()))
        print("PASS archived manual refusal did not consume a run; baseline pinned across a new commit, exact restart receipt", flush=True)

        service = stack.enter_context(subprocess.Popen(
            [binary.with_name("pilsner-automation"), "--home", home, "--cli", binary, "serve"],
            cwd=repo, env=env, stderr=subprocess.PIPE, text=True))
        stack.callback(lambda: service.poll() is None and service.terminate())
        db_path = home / "automation/schedules.db"
        wait_for(lambda: (home / "automation/service.lock").exists(), bool)
        # The normal polling service owns the actual reservation. Advance only
        # this disposable fixture clock to keep the test below one minute.
        with closing(sqlite3.connect(db_path)) as db, db:
            db.execute("UPDATE schedules SET next_at=? WHERE id=?", (int(time.time()) + 2, schedule_id))
        due = wait_for(logs, lambda runs: len(runs) == 2 and all(r.get("experimentRunId") for r in runs))
        assert len({r["experimentRunId"] for r in due}) == 2
        assert call("schedule/inspect", scheduleId=schedule_id)["schedule"]["status"] == "completed"
        assert call("schedule/run-once", scheduleId=schedule_id)["error"]
        assert len(inspect()["runs"]) == 2
        print("PASS real due service, two distinct receipts, and finite run cap", flush=True)


if __name__ == "__main__":
    assert os.environ.get("PILSNER_OFFLINE") == "1"
    with tempfile.TemporaryDirectory(prefix="scheduled-experiment-") as tmp:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(tmp))
