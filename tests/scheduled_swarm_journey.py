#!/usr/bin/env python3
"""Exercise reviewed Swarm schedules on a disposable loopback host."""
from contextlib import ExitStack, closing
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from daemon_password_journey import PasswordWire
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


PRIVATE_PROMPT = "Synthetic gated step: report the fixture result."
POLICY = {"providerAllowlist": ["mock"], "hostAllowlist": [], "networkAllowed": False,
          "externalDestinations": [], "requireTwoPersonR3": True}


def wait_for(read, ready, seconds=20):
    deadline = time.monotonic() + seconds
    while True:
        value = read()
        if ready(value):
            return value
        assert time.monotonic() < deadline, value
        time.sleep(0.1)


def exercise(binary, root):
    home, repo = root / "host", root / "repo"
    home.mkdir(mode=0o700)
    repo.mkdir()
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    (repo / "README.md").write_text("scheduled Swarm input\n")
    for args in [("init", "-q"), ("add", "README.md"), ("-c", "user.name=Fixture", "-c",
                 "user.email=fixture@example.invalid", "commit", "-qm", "Fixture")]:
        subprocess.run(["git", *args], cwd=repo, env=env, check=True, timeout=10)
    password = root / "password"
    password.touch(mode=0o600)
    password.write_text("fixture-swarm-observer-password\n")
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(password),
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
            "mock": {"adapter": "mock", "probe": False, "defaultModel": "e2e-fast-stream",
                     "models": [{"id": "e2e-fast-stream", "label": "Fixture", "isDefault": True}]},
        },
    }))

    def cli(*args):
        return json.loads(subprocess.check_output([binary, "--home", home, "--json", *args],
                                                 cwd=repo, env=env, timeout=20))

    with ExitStack() as stack:
        daemon = stack.enter_context(FixtureHost(binary, home, env))
        endpoint = daemon.start()
        workspace = cli("workspace", "create", repo)["id"]
        agent = cli("rpc", "agent.create", json.dumps({
            "workspaceId": workspace, "provider": "mock", "title": "Isolated worker",
        }))["id"]

        def owner_connection():
            credential = (home / "runtime/local-credential").read_text().strip()
            return stack.enter_context(Wire(endpoint["listen"], credential, str(uuid4())))

        owner = owner_connection()
        guest = stack.enter_context(PasswordWire(endpoint["listen"], password.read_text().strip()))

        def wire_call(kind, reply, *, request_id=None, wire=None, **data):
            wire = wire if wire is not None else owner
            key = request_id or str(uuid4())
            wire.send(kind, requestId=key, **data)
            return wire.receive(reply, key, timeout=15)

        def schedule(method, *, denied=False, **data):
            kind = f"schedule/{method}"
            reply = wire_call(kind, kind + "/response", **data)
            assert bool(reply["error"]) == denied, reply
            assert "scheduleDispatchToken" not in json.dumps(reply), reply
            assert PRIVATE_PROMPT not in json.dumps(reply), reply
            return reply

        def swarm(method, *, denied=False, **data):
            kind = f"workspace.swarm.{method}"
            return wire_call(kind + ".request", "rpc_error" if denied else kind + ".response", **data)

        def inspect(swarm_id, **data):
            return swarm("inspect", swarmId=swarm_id, **data)

        def review(title):
            graph = {"id": "swarm_" + str(uuid4()), "ownerId": "supplied-owner",
                     "workspaceId": workspace, "title": title, "autoApproveThrough": 2,
                     "createdAt": "client-time", "updatedAt": "client-time",
                     "nodes": [{"id": "review", "title": "Gated analysis", "kind": "analysis",
                                "dependsOn": [], "topology": "local", "riskClass": "r3",
                                "maxAttempts": 1, "requiredArtifacts": [], "provider": "mock",
                                "agentId": agent, "prompt": PRIVATE_PROMPT}]}
            saved = swarm("create", definition=graph)["swarm"]
            assert saved["ownerId"] == "local-owner", saved
            update = swarm("policy.update", swarmId=saved["id"], policy=POLICY, expectedPolicyRevision=1)
            snap = inspect(saved["id"])
            assert snap["policyRevision"] == update["policyRevision"] == 2
            digest = snap["scheduleDefinitionDigest"]
            assert re.fullmatch("[0-9a-f]{64}", digest), snap
            return {"type": "swarm", "swarmId": saved["id"], "workspaceId": workspace,
                    "targetHostId": endpoint["serverId"], "policyRevision": snap["policyRevision"],
                    "definitionDigest": digest}

        def input_for(target, max_runs=2):
            return {"name": "Reviewed recurrence", "cadence": {"type": "every", "everyMs": 60000},
                    "maxRuns": max_runs, "target": target,
                    "expiresAt": (datetime.now(timezone.utc) + timedelta(minutes=10)).isoformat()}

        def create_job(target, max_runs=2):
            return schedule("create", **input_for(target, max_runs))["schedule"]["id"]

        def logs(job):
            return schedule("logs", scheduleId=job)["runs"]

        host_db = home / "data/pilsner.db"

        def no_provider_dispatch():
            with closing(sqlite3.connect(host_db.as_uri() + "?mode=ro", uri=True)) as db:
                assert db.execute(
                    "SELECT COUNT(*) FROM send_outcomes WHERE agent_id=?", (agent,)
                ).fetchone() == (0,)

        def run_requires_review(swarm_id, receipt):
            assert receipt["status"] == "succeeded" and receipt["agentId"] is None, receipt
            assert receipt["workspaceId"] == workspace and not receipt.get("experimentRunId"), receipt
            run_id = receipt["swarmRunId"]
            assert re.fullmatch(r"swarmrun_[0-9a-f]{32}", run_id), receipt
            snap = inspect(swarm_id, runId=run_id)
            assert snap["runId"] == run_id, snap
            attempt, = snap["attempts"]
            approval, = snap["approvals"]
            assert attempt["status"] == "waiting_approval" and approval["status"] == "pending", snap
            no_provider_dispatch()
            return snap, attempt, approval

        target = review("Manual and timer")
        swarm_id = target["swarmId"]
        create = input_for(target)
        for field, wrong in [("targetHostId", "other-host"), ("workspaceId", "other-workspace"),
                             ("swarmId", "other-swarm"), ("policyRevision", 1),
                             ("definitionDigest", "0" * 64)]:
            schedule("create", denied=True, **{**create, "target": {**target, field: wrong}})
        for changes in [{"prompt": PRIVATE_PROMPT}, {"maxRuns": 33}, {"runOnCreate": True},
                        {"cadence": {"type": "every", "everyMs": 1000}}]:
            schedule("create", denied=True, **{**create, **changes})
        schedule("create", denied=True, **{k: v for k, v in create.items() if k != "expiresAt"})
        schedule("create", denied=True, wire=guest, **create)
        saved = schedule("create", **create)["schedule"]
        assert saved["target"] == target and saved["prompt"] == "" and saved["maxRuns"] == 2, saved
        job = saved["id"]
        assert job not in {row["id"] for row in schedule("list", wire=guest)["schedules"]}
        for method in ("logs", "inspect", "pause", "resume", "run-once", "delete"):
            schedule(method, denied=True, wire=guest, scheduleId=job)
        schedule("update", denied=True, scheduleId=job, name="Rename")
        assert schedule("inspect", scheduleId=job)["schedule"]["status"] == "active"
        assert not logs(job) and not inspect(swarm_id)["runs"]

        manual_key = str(uuid4())
        cli("workspace", "archive", workspace)
        try:
            reply = schedule("run-once", denied=True, scheduleId=job, request_id=manual_key)
            assert "archived" in reply["error"], reply
            assert not logs(job)
        finally:
            cli("workspace", "restore", workspace)

        for _ in range(2):
            schedule("run-once", scheduleId=job, request_id=manual_key)
        first, = logs(job)
        snap, attempt, approval = run_requires_review(swarm_id, first)
        refusal = swarm("approval.decide", denied=True,
                        swarmId=swarm_id, runId=first["swarmRunId"], nodeId=attempt["nodeId"],
                        attemptId=attempt["id"], approvalId=approval["id"], decision="approved",
                        reason="The schedule starter cannot approve this", idempotencyKey=str(uuid4()),
                        expectedRunRevision=snap["runs"][0]["revision"], expectedPolicyRevision=2)
        assert "cannot approve your own" in refusal["error"], refusal
        assert inspect(swarm_id)["approvals"][0]["status"] == "pending"
        owner.close()
        endpoint = daemon.restart()
        owner = owner_connection()
        schedule("run-once", scheduleId=job, request_id=manual_key)
        assert logs(job) == [first]
        assert [run["id"] for run in inspect(swarm_id)["runs"]] == [first["swarmRunId"]]
        swarm("control", action="cancel", swarmId=swarm_id, runId=first["swarmRunId"],
              expectedRunRevision=snap["runs"][0]["revision"], expectedPolicyRevision=2,
              idempotencyKey=str(uuid4()))
        print("PASS exact owner scope, guest and archive refusals, and durable manual replay", flush=True)

        policy_target = review("Policy changes")
        policy_job = create_job(policy_target)
        policy_swarm = policy_target["swarmId"]
        assert swarm("policy.update", swarmId=policy_swarm, expectedPolicyRevision=2,
                     policy={**POLICY, "requireTwoPersonR3": False})["policyRevision"] == 3
        schedule("run-once", denied=True, scheduleId=policy_job)
        schedule("pause", scheduleId=policy_job)
        schedule("resume", denied=True, scheduleId=policy_job)
        assert not logs(policy_job) and not inspect(policy_swarm)["runs"]

        stale_target = review("Definition changes")
        stale_job = create_job(stale_target, max_runs=1)
        stale_swarm = stale_target["swarmId"]
        # Change only the disposable saved graph, independently of its policy revision.
        with closing(sqlite3.connect(host_db)) as db, db:
            assert db.execute("UPDATE swarms SET title=? WHERE id=?",
                              ("Edited workflow fixture", stale_swarm)).rowcount == 1
        changed = inspect(stale_swarm)
        assert changed["scheduleDefinitionDigest"] != stale_target["definitionDigest"], changed
        assert changed["policyRevision"] == stale_target["policyRevision"]
        schedule("run-once", denied=True, scheduleId=stale_job)
        assert not logs(stale_job) and not changed["runs"]

        paused_target, deleted_target = review("Paused"), review("Deleted")
        paused_job, deleted_job = create_job(paused_target), create_job(deleted_target)
        schedule("pause", scheduleId=paused_job)
        schedule("pause", scheduleId=deleted_job)
        schedule("delete", scheduleId=deleted_job)
        schedule("inspect", denied=True, scheduleId=deleted_job)

        embedded = review("Host-only timer")
        embedded_job = create_job(embedded, max_runs=1)
        with closing(sqlite3.connect(home / "automation/schedules.db")) as db, db:
            db.execute("UPDATE schedules SET next_at=? WHERE id=?", (int(time.time()) + 2, embedded_job))
        host_run, = wait_for(lambda: logs(embedded_job),
                             lambda rows: rows and rows[0].get("swarmRunId"))
        run_requires_review(embedded["swarmId"], host_run)
        assert not (home / "automation/service.lock").exists()
        print("PASS host-only timer queued an approval without the standalone scheduler", flush=True)

        service = stack.enter_context(subprocess.Popen(
            [binary.with_name("pilsner-automation"), "--home", home, "--cli", binary, "serve"],
            cwd=repo, env=env, stderr=subprocess.PIPE, text=True))
        stack.callback(lambda: service.poll() is None and service.terminate())
        wait_for(lambda: (home / "automation/service.lock").exists(), bool)
        # Set due times in the disposable ledger, then let the real polling service dispatch.
        with closing(sqlite3.connect(home / "automation/schedules.db")) as db, db:
            due = int(time.time()) + 2
            for job_id in (job, stale_job, paused_job):
                assert db.execute("UPDATE schedules SET next_at=? WHERE id=?",
                                  (due, job_id)).rowcount == 1
        receipts = wait_for(lambda: logs(job),
                            lambda rows: len(rows) == 2 and all(row.get("swarmRunId") for row in rows))
        timer, = [row for row in receipts if row["id"] != first["id"]]
        assert timer["swarmRunId"] != first["swarmRunId"]
        run_requires_review(swarm_id, timer)
        stale, = wait_for(lambda: logs(stale_job),
                          lambda rows: rows and rows[0]["status"] == "failed")
        assert not stale.get("swarmRunId") and not inspect(stale_swarm)["runs"]
        assert schedule("inspect", scheduleId=job)["schedule"]["status"] == "completed"
        schedule("run-once", denied=True, scheduleId=job)
        assert not logs(paused_job)
        assert not inspect(paused_target["swarmId"])["runs"]
        assert not inspect(deleted_target["swarmId"])["runs"]
        assert len(inspect(swarm_id)["runs"]) == 2
        assert logs(embedded_job) == [host_run]
        no_provider_dispatch()
        print("PASS real timer receipt, stale refusal, finite cap, inert paused/deleted jobs and pending R3 review",
              flush=True)


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 2 or os.environ.get("PILSNER_OFFLINE") != "1":
        sys.exit("Run python3 -B tests/scheduled_swarm_journey.py PILSNER in the offline launcher")
    with tempfile.TemporaryDirectory(prefix="scheduled-swarm-") as tmp:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(tmp))
