#!/usr/bin/env python3
"""Exercise exact Hub Swarm consent, admission, and report recovery on loopback."""
from contextlib import ExitStack, closing
import json
import os
from pathlib import Path
import re
import secrets
import sqlite3
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from hub_experiment_journey import http
from hub_login_journey import await_hub_address, check_no_secrets, child
from hub_outcome_fixture import confirm_local_ack, confirm_outcome, confirm_review_notice, expire_outcome_window, outcome_row, restart_hub, stop_hub
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire
from scheduled_swarm_journey import wait_for


def exercise(binary, root):
    home, repo = root / "host", root / "repo"
    home.mkdir(mode=0o700)
    repo.mkdir()
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    (repo / "README.md").write_text("Disposable Hub Swarm fixture\n")
    for args in [("init", "-q"), ("add", "README.md"), ("-c", "user.name=Fixture", "-c",
                 "user.email=fixture@example.invalid", "commit", "-qm", "Fixture")]:
        subprocess.run(["git", *args], cwd=repo, env=env, check=True, timeout=10)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }))
    admin = secrets.token_hex(32)
    credentials = [admin]
    hub_db = root / "hub.sqlite"
    org = "/v1/organizations/demo"
    trigger = org + "/triggers/check-swarm"

    def cli(*args, extra=None):
        result = subprocess.run([binary, "--home", home, "--json", *args], cwd=repo,
                                env={**env, **(extra or {})}, capture_output=True, timeout=25)
        check_no_secrets(result.stdout + result.stderr, credentials)
        assert result.returncode == 0, result.stderr.decode(errors="replace")
        return json.loads(result.stdout) if result.stdout else None

    def hub_state(run):
        with closing(sqlite3.connect(hub_db)) as db:
            return db.execute("SELECT state,details,local_agent_id FROM runs WHERE id=?", (run,)).fetchone()

    with ExitStack() as stack:
        daemon = stack.enter_context(FixtureHost(binary, home, env))
        endpoint = daemon.start()
        hub = stack.enter_context(child(
            [binary.with_name("pilsner-hub"), "--database", hub_db, "--bind", "127.0.0.1:0"],
            root, {**env, "PILSNER_HUB_BOOTSTRAP_TOKEN": admin}, credentials))
        origin = "http://" + await_hub_address(hub, time.monotonic() + 90, credentials)
        http(origin, "/v1/organizations", admin, {"id": "demo", "title": "Swarm fixture"}, status=201)
        enrollment = http(origin, org + "/keys", admin, {"scopes": ["daemons:enroll"]}, status=201)["token"]
        credentials.append(enrollment)
        workspace = cli("workspace", "create", repo)["id"]
        cli("hub", "connect", origin, "--name", "fixture", "--permission", "hub.execute",
            "--allow-workspace", workspace, extra={"PILSNER_HUB_API_KEY": enrollment})
        worker = json.loads((home / "hub-worker.json").read_text())
        credentials.append(worker["token"])

        def connect():
            token = (home / "runtime/local-credential").read_text().strip()
            credentials.append(token)
            return stack.enter_context(Wire(endpoint["listen"], token, str(uuid4())))

        owner = connect()
        assert owner.server_info["swarmHubSchedules"] == 1

        def rpc(kind, *, wire=None, denied=False, **payload):
            wire = owner if wire is None else wire
            key = str(uuid4())
            wire.send(kind, requestId=key, **payload)
            response = kind + "/response" if kind.startswith("schedule/") else kind.removesuffix(".request") + ".response"
            result = wire.receive(response, key, timeout=20)
            check_no_secrets(json.dumps(result).encode(), credentials)
            assert bool(result.get("error")) == denied, result
            return result

        def swarm(method, **payload):
            return rpc("workspace.swarm." + method + ".request", **payload)

        graph = swarm("create", definition={
            "id": "swarm_" + str(uuid4()), "workspaceId": workspace, "ownerId": "local-owner",
            "title": "Review Hub admission", "autoApproveThrough": 0, "evaluatorRequired": False,
            "createdAt": "fixture", "updatedAt": "fixture",
            "nodes": [{"id": "review", "title": "Review first", "kind": "analysis", "topology": "local",
                       "riskClass": "r3", "maxAttempts": 1, "dependsOn": [], "requiredArtifacts": []}],
        })["swarm"]["id"]

        def inspect(**payload):
            return swarm("inspect", swarmId=graph, **payload)

        initial = inspect()
        swarm("policy.update", swarmId=graph, expectedPolicyRevision=initial["policyRevision"],
              policy={**initial["policy"], "requireTwoPersonR3": True})
        snapshot = inspect()
        digest = snapshot["scheduleDefinitionDigest"]
        policy = snapshot["policyRevision"]
        assert re.fullmatch(r"[a-f0-9]{64}", digest)
        schedule = rpc("schedule/create", name="One Hub admission", maxRuns=1, expiresIn="1d",
                       cadence={"type": "every", "everyMs": 3600000},
                       target={"type": "swarm", "workspaceId": workspace, "swarmId": graph,
                               "targetHostId": endpoint["serverId"], "policyRevision": policy,
                               "definitionDigest": digest})["schedule"]["id"]
        target = {"worker": worker["id"], "schedule_id": schedule, "swarm_id": graph,
                  "target_host_id": endpoint["serverId"], "policy_revision": policy, "definition_digest": digest}
        document = {"name": "check-swarm", "on": {"manual.run": {}},
                    "run": {"target": {"workspace": workspace}, "swarm_schedule": target,
                            "notify": "fixture-receiver", "notify_events": ["review_needed"]}}

        def publish(previous):
            http(origin, trigger, admin, json.dumps(document), method="PUT", headers={"If-Match": str(previous)})
            [entry] = http(origin, org + "/triggers", admin, method="GET")
            assert entry["swarm_schedule"] is True
            review = entry["manual_swarm"]
            assert review == {"revision": previous + 1, "workspace": workspace, "target": target}, review
            return review

        def emit(key, review, status=202):
            return http(origin, trigger + "/dispatch", admin,
                        {"delivery_key": key, "reviewed_swarm": review}, status=status)

        def pickup(wire=None):
            result = rpc("schedule/swarm-hub-get", wire=wire, scheduleId=schedule)
            assert (result["scheduleId"], result["workspaceId"], result["swarmId"], result["targetHostId"],
                    result["hubOrigin"], result["workerId"], result["policyRevision"], result["definitionDigest"]) == (
                schedule, workspace, graph, endpoint["serverId"], origin, worker["id"], policy, digest)
            return result

        def consent(review, revision, *, wire=None, denied=False):
            return rpc("schedule/swarm-hub-set", wire=wire, denied=denied, scheduleId=schedule,
                       enabled=True, reviewedRequestId=review, trigger="check-swarm", revision=revision)

        def logs():
            return rpc("schedule/logs", scheduleId=schedule)["runs"]

        revision_one = publish(0)
        [obsolete] = emit("default-off", revision_one)["run_ids"]
        disabled = pickup()
        assert not disabled["enabled"] and disabled["health"] == "disabled"
        consent(str(uuid4()), 1, denied=True)
        other = connect()
        consent(disabled["requestId"], 1, wire=other, denied=True)
        other.close()
        assert hub_state(obsolete)[0] == "queued" and not logs() and not inspect()["runs"]
        revision_two = publish(1)
        consent(pickup()["requestId"], 1, denied=True)
        assert not pickup()["enabled"] and not logs() and hub_state(obsolete)[0] == "queued"
        emit("stale-review", revision_one, status=409)
        emit("forged-target", {**revision_two, "target": {**target, "definition_digest": "f" * 64}}, status=409)
        accepted = pickup()["requestId"]
        assert consent(accepted, 2)["enabled"]
        consent(accepted, 2, denied=True)
        owner.close()
        endpoint = daemon.restart()
        owner = connect()
        assert not pickup()["enabled"] and hub_state(obsolete)[0] == "queued"
        assert not logs() and not inspect()["runs"]
        print("PASS default-off, forged and one-use consent, stale trigger, and restart clears permit", flush=True)

        [first] = emit("admit-once", revision_two)["run_ids"]
        assert emit("admit-once", revision_two)["run_ids"] == [first]
        # Refuse the final Hub write while leaving its real claim and binding endpoints available.
        with closing(sqlite3.connect(hub_db)) as db, db:
            db.execute("""CREATE TRIGGER fixture_report_outage BEFORE UPDATE OF state ON runs
                          WHEN NEW.state='succeeded'
                          BEGIN SELECT RAISE(ABORT,'fixture report unavailable'); END""")
        assert consent(pickup()["requestId"], 2)["enabled"]
        [receipt] = wait_for(logs, lambda rows: bool(rows and rows[0].get("swarmRunId")), seconds=40)
        run_id = receipt["swarmRunId"]
        waiting = inspect(runId=run_id)
        [attempt], [approval] = waiting["attempts"], waiting["approvals"]
        assert receipt["status"] == "succeeded" and receipt["agentId"] is None
        assert attempt["status"] == "waiting_approval" and not attempt.get("startedAt") and not attempt.get("agentId")
        assert approval["status"] == "pending" and approval["riskClass"] == "r3"
        assert hub_state(first)[0] == "leased" and pickup()["runCount"] == 1
        owner.close()
        endpoint = daemon.restart()
        owner = connect()
        assert not pickup()["enabled"] and logs() == [receipt]
        with closing(sqlite3.connect(hub_db)) as db, db:
            db.execute("DROP TRIGGER fixture_report_outage")
            assert db.execute("UPDATE runs SET lease_until_ms=0 WHERE id=? AND state='leased'", (first,)).rowcount == 1
        state, details, agent = wait_for(lambda: hub_state(first), lambda row: row[0] == "succeeded", seconds=40)
        assert state == "succeeded" and json.loads(details) == {"swarmRunId": run_id} and agent is None
        [excess] = emit("over-cap", revision_two)["run_ids"]
        consent(pickup()["requestId"], 2, denied=True)
        assert not pickup()["enabled"] and pickup()["runCount"] == 1
        assert hub_state(excess)[0] == "queued" and logs() == [receipt]
        assert [run["id"] for run in inspect()["runs"]] == [run_id]
        print("PASS report outage and restart recovered the exact receipt without a new permit or a second run", flush=True)

        bound = outcome_row(hub_db, first)
        assert bound[:3] == (run_id, None, None) and bound[4] is None
        confirm_review_notice(hub_db, first)
        stop_hub(hub)
        swarm("control", action="cancel", swarmId=graph, runId=run_id,
              expectedRunRevision=inspect(runId=run_id)["runs"][0]["revision"],
              expectedPolicyRevision=policy, idempotencyKey=str(uuid4()))
        assert inspect(runId=run_id)["runs"][0]["status"] == "canceled"
        owner.close()
        endpoint = daemon.restart()
        owner = connect()
        assert inspect(runId=run_id)["runs"][0]["status"] == "canceled"
        assert outcome_row(hub_db, first) == bound
        restart_hub(stack, binary, root, env, credentials, hub_db, admin, origin)
        terminal = confirm_outcome(hub_db, origin, worker, first, run_id, "canceled")
        confirm_local_ack(home, first)
        assert terminal[3] == bound[3] and not pickup()["enabled"] and logs() == [receipt]
        assert [run["id"] for run in inspect()["runs"]] == [run_id]
        expire_outcome_window(hub_db, origin, worker, first, run_id, "canceled")
        print("PASS exact Swarm outcome survived Hub outage and daemon restart; conflicting and expired replays refused", flush=True)


if __name__ == "__main__":
    assert os.environ.get("PILSNER_OFFLINE") == "1"
    assert len(sys.argv) == 2, "Pass the local pilsner binary alongside pilsner-hub"
    with tempfile.TemporaryDirectory(prefix="hub-swarm-schedule-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
