#!/usr/bin/env python3
"""Exercise Hub trigger, worker claim, and bounded experiment admission on loopback."""
from contextlib import ExitStack, closing
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import secrets
import sqlite3
import subprocess
import sys
import tempfile
import time
from urllib.parse import urlsplit
from uuid import uuid4

from hub_login_journey import await_hub_address, check_no_secrets, child
from hub_outcome_fixture import confirm_local_ack, confirm_outcome, confirm_review_notice, outcome_row, restart_hub, stop_hub
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


def http(origin, path, token, body=None, *, status=200, method="POST", headers=None):
    is_yaml = isinstance(body, str)
    payload = body.encode() if is_yaml else json.dumps(body).encode() if body is not None else None
    fields = {"Authorization": "Bearer " + token}
    if payload is not None:
        fields["Content-Type"] = "application/yaml" if is_yaml else "application/json"
    fields.update(headers or {})
    with closing(HTTPConnection(urlsplit(origin).netloc, timeout=8)) as conn:
        conn.request(method, path, payload, fields)
        response = conn.getresponse()
        raw = response.read()
        assert response.status == status, (path, response.status, status)
        return json.loads(raw) if raw and response.status < 300 else None


def exercise(binary, root, managed=None):
    home, repo = root / "host", root / "repo"
    home.mkdir(mode=0o700)
    repo.mkdir()
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    (repo / "README.md").write_text("committed Hub measurement\n")
    for args in [("init", "-q"), ("add", "README.md"), ("-c", "user.name=Fixture", "-c",
                 "user.email=fixture@example.invalid", "commit", "-qm", "Fixture")]:
        subprocess.run(["git", *args], cwd=repo, env=env, check=True, timeout=5)
    (home / "config.json").write_text(json.dumps({"listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")}}))
    admin = secrets.token_hex(32)
    credentials = [admin]
    hub_db = root / "hub.sqlite"
    org = "/v1/organizations/demo"
    local_path = "/api/hub/experiment-dispatch"

    def run(argv, extra=None):
        result = subprocess.run(argv, cwd=repo, env={**env, **(extra or {})}, capture_output=True, timeout=25)
        check_no_secrets(result.stdout + result.stderr, credentials)
        assert result.returncode == 0, result.stderr.decode(errors="replace")
        return json.loads(result.stdout) if result.stdout else None

    def cli(*args, extra=None):
        return run([binary, "--home", home, "--json", *args], extra)

    with ExitStack() as stack:
        if managed is not None:
            from hub_experiment_managed import ManagedFixtureHost, ManagedWire, exercise_managed_swarm, managed_policy

        daemon_type = ManagedFixtureHost if managed is not None else FixtureHost
        daemon = stack.enter_context(daemon_type(binary, home, env))
        endpoint = daemon.start()
        hub = stack.enter_context(child(
            [binary.with_name("pilsner-hub"), "--database", hub_db, "--bind", "127.0.0.1:0"],
            root, {**env, "PILSNER_HUB_BOOTSTRAP_TOKEN": admin}, credentials))
        origin = "http://" + await_hub_address(hub, time.monotonic() + 90, credentials)
        http(origin, "/v1/organizations", admin, {"id": "demo", "title": "Experiment fixture"}, status=201)
        enrollment = http(origin, org + "/keys", admin, {"scopes": ["daemons:enroll"]}, status=201)["token"]
        credentials.append(enrollment)
        workspace = cli("workspace", "create", repo)["id"]
        cli("hub", "connect", origin, "--name", "fixture", "--permission", "hub.execute",
            "--allow-workspace", workspace, extra={"PILSNER_HUB_API_KEY": enrollment})
        worker = json.loads((home / "hub-worker.json").read_text())
        worker_path = f"/v1/workers/{worker['id']}"
        credentials.append(worker["token"])
        other = http(origin, org + "/workers", admin, {"name": "other", "workspaces": [workspace]}, status=201)
        credentials.append(other["token"])
        set_grant = None
        if managed is not None:
            daemon.stop()
            wrapper, set_grant, mint_approval, approval_exists = managed_policy(root, home, binary, *managed, env)
            daemon.argv[0] = wrapper
            daemon.managed = True
            endpoint = daemon.start()

        def connect():
            token = (home / "runtime/local-credential").read_text().strip()
            credentials.append(token)
            wire = ManagedWire if managed is not None else Wire
            return token, stack.enter_context(wire(endpoint["listen"], token, str(uuid4())))

        local_key, owner = connect()

        def call(kind, *, refusal=None, refusal_kind="rpc_error", **fields):
            key = str(uuid4())
            owner.send(kind, requestId=key, **fields)
            response = (kind + "/response" if kind.startswith("schedule/")
                        else kind.removesuffix(".request") + ".response")
            result = owner.receive(response if refusal is None else refusal_kind, key, timeout=10)
            check_no_secrets(json.dumps(result).encode(), credentials)
            if refusal is None:
                assert not result.get("error"), result
            else:
                assert refusal in (result.get("error") or ""), result
                if refusal_kind == "rpc_error":
                    assert result["requestType"] == kind, result
            return result

        budget = 60 if managed is not None else 10
        assert owner.server_info.get("workflowAttention") == 1
        def reviews():
            inbox = call("workspace.workflow.attention.request")
            assert inbox["serverId"] == endpoint["serverId"] and inbox["hasMore"] is False
            for row in inbox["items"]:
                assert set(row) == {"workspaceId", "subjectId", "runId", "title", "kind", "since", "count"}
            return inbox["items"]

        assert not reviews()
        definition = {"id": "exp_" + str(uuid4()), "workspaceId": workspace, "ownerId": "fixture",
                      "title": "Hub byte measurement", "objective": "Measure committed bytes", "hypothesis": "",
                      "baselineCommit": "HEAD", "targetHostId": endpoint["serverId"], "topology": "local",
                      "allowedPaths": ["README.md"], "allowedCommands": ["pilsner:source-bytes"], "providerAllowlist": [],
                      "budget": {"wallClockSeconds": budget, "providerBudgetCents": 0, "computeSeconds": budget,
                                 "maxAttempts": 2, "maxArtifactBytes": 65536},
                      "evaluator": {"command": "pilsner:source-bytes", "metricName": "bytes", "direction": "lowerIsBetter",
                                    "targetValue": None, "tolerance": None, "version": "v1", "protectedPaths": []},
                      "createdAt": "2026-12-29T00:00:00Z", "updatedAt": "2026-12-29T00:00:00Z"}
        experiment = call("workspace.experiment.create.request", definition=definition)["experiment"]
        schedule = call("schedule/create", name="Hub fixture", cadence={"type": "every", "everyMs": 3600000},
                        maxRuns=2, expiresIn="1d", target={"type": "experiment", "experimentId": experiment["id"],
                                          "workspaceId": workspace, "targetHostId": endpoint["serverId"]})["schedule"]["id"]
        target = {"worker": worker["id"], "schedule_id": schedule, "experiment_id": experiment["id"],
                  "target_host_id": endpoint["serverId"]}
        trigger = org + "/triggers/measure"
        yaml = ("name: measure\non:\n  manual.run: {}\nrun:\n"
                f"  target: {{ workspace: {workspace} }}\n  experiment_schedule: {json.dumps(target)}\n")
        for incompatible in ("  prompt: no agents\n", "  agent: {provider: codex}\n", "  reply: true\n"):
            http(origin, trigger, admin, yaml + incompatible, method="PUT", headers={"If-Match": "0"}, status=422)
        if managed is None:
            yaml += "  notify: fixture-receiver\n  notify_events: [review_needed]\n"
        http(origin, trigger, admin, yaml, method="PUT", headers={"If-Match": "0"})

        saved, = http(origin, org + "/triggers", admin, method="GET")
        reviewed = saved["manual_research"]
        assert reviewed == {"revision": 1, "workspace": workspace, "target": target}
        for change in [{"revision": 2}, {"workspace": "other"},
                       {"target": {**target, "worker": other["id"]}},
                       {"target": {**target, "experiment_id": "changed"}}]:
            http(origin, trigger + "/dispatch", admin,
                 {"delivery_key": "first", "reviewed_research": {**reviewed, **change}}, status=409)
        http(origin, trigger + "/dispatch", admin,
             {"delivery_key": "first", "reviewed_research": reviewed, "prompt": "ignored"}, status=422)

        def emit(delivery):
            return http(origin, trigger + "/dispatch", admin,
                        {"delivery_key": delivery, "reviewed_research": reviewed}, status=202)["run_ids"]

        def claim(headers=None, identity=worker):
            return http(origin, f"/v1/workers/{identity['id']}/claim-experiment",
                        identity["token"], headers=headers)["job"]

        def connector():
            return run([binary.with_name("pilsner-hub-connector"), "--saved", "--pilsner-home", home,
                        "--state", root / "connector", "--allow-workspace", workspace,
                        "--allow-experiment-schedule", schedule, "--once"])

        def submit(job, payload=None, *, status=200, credential=None, extra_headers=None):
            body = {key: job[key] for key in ("run_id", "lease_token", "workspace")}
            body["target"] = job["experiment_schedule"]
            body.update(payload or {})
            return http("http://" + endpoint["listen"], local_path, credential or local_key,
                        body, status=status, headers=extra_headers)

        def ledger():
            return call("workspace.experiment.inspect.request", experimentId=experiment["id"])

        def logs():
            return call("schedule/logs", scheduleId=schedule)["runs"]

        def wait_measurements(count):
            end = time.monotonic() + (50 if managed is not None else 12)
            while time.monotonic() < end:
                result = ledger()
                if len(result["metricHistory"]) == count:
                    assert len(result["runs"]) == count and len(result["attempts"]) == 1
                    assert all(metric["value"] == str(len((repo / "README.md").read_bytes())) for metric in result["metricHistory"])
                    return result
                time.sleep(0.1)
            raise AssertionError(("Expected experiment measurement did not finish",
                                  [(item["status"], item.get("failureReason"))
                                   for item in result["attempts"]]))

        hdr = {"x-pilsner-experiment-schedules": schedule}
        first, = emit("first")
        assert emit("first") == [first]
        assert http(origin, worker_path + "/claim", worker["token"])["job"] is None
        assert claim() is None and claim(hdr, other) is None
        job = claim(hdr)
        assert job["run_id"] == first and job["experiment_schedule"] == target
        assert not job["prompt"] and not job.get("agent_id") and not job.get("trigger_mcp")
        http(origin, worker_path + f"/runs/{first}/binding", worker["token"],
             {"lease_token": job["lease_token"]}, status=404)
        submit(job, status=403, credential="invalid")
        submit(job, status=403, extra_headers={"Origin": "http://example.invalid"})
        submit(job, {"lease_token": "a" * 64}, status=403)
        submit(job, {"workspace": "foreign"}, status=403)
        submit(job, {"target": {**target, "experiment_id": "other"}}, status=403)
        if set_grant is not None:
            submit(job, status=403)
            assert not logs() and not ledger()["runs"]
            set_grant(True)
        call("schedule/pause", scheduleId=schedule)
        submit(job, status=403)
        call("schedule/resume", scheduleId=schedule)
        assert not logs() and not ledger()["runs"]
        print("PASS worker capability, exact-target, local authorization and pause refusals", flush=True)

        receipt = submit(job)
        assert submit(job) == receipt
        run_id = receipt["experimentRunId"]
        assert wait_measurements(1)["runs"][0]["id"] == run_id
        [item] = reviews()
        assert item["workspaceId"] == workspace and item["runId"] == run_id
        assert item["kind"] == "experimentReview" and item["subjectId"] == experiment["id"]
        assert len(logs()) == 1 and logs()[0]["experimentRunId"] == run_id
        if set_grant is not None:
            set_grant(False)
            submit(job, status=403)
            assert len(logs()) == 1 and len(ledger()["runs"]) == 1
            set_grant(True)
            assert submit(job) == receipt
            print("PASS managed grant is required for new work and exact replay", flush=True)
        owner.close()
        endpoint = daemon.restart()
        local_key, owner = connect()
        # Simulate interruption after the host wrote its run but before schedule
        # acceptance or the Hub report. Advance only the disposable lease clock.
        with closing(sqlite3.connect(home / "automation/schedules.db")) as db, db:
            db.execute("UPDATE schedule_runs SET status='started',ended=NULL,experiment_run_id=NULL")
            db.execute("UPDATE schedules SET last_status='started' WHERE id=?", (schedule,))
        with closing(sqlite3.connect(hub_db)) as db, db:
            db.execute("UPDATE runs SET lease_until_ms=? WHERE id=?", (0, first))
        submit(job, status=403)
        connector()
        with closing(sqlite3.connect(hub_db)) as db:
            state, details, agent, attempts = db.execute(
                "SELECT state,details,local_agent_id,attempts FROM runs WHERE id=?", (first,)).fetchone()
        assert (state, json.loads(details), agent, attempts) == ("succeeded", receipt, None, 2)
        assert wait_measurements(1)["runs"][0]["id"] == run_id and len(logs()) == 1
        assert logs()[0]["experimentRunId"] == run_id
        assert emit("first") == [first]
        print("PASS duplicate delivery and lease recovery after host restart returned the exact receipt", flush=True)

        if managed is None:
            bound = outcome_row(hub_db, first)
            assert bound[:3] == (run_id, None, None) and bound[4] is None
            confirm_review_notice(hub_db, first)
            stop_hub(hub)
        assert call("workspace.experiment.decision.request", runId=run_id, decision="keep",
                    reason="Fixture measurement", idempotencyKey=str(uuid4()))["applied"]
        if managed is None:
            owner.close()
            daemon.stop()
            journal = home / "automation/schedules.db"
            with closing(sqlite3.connect(journal)) as db, db:
                db.execute("ALTER TABLE hub_workflow_outcomes DROP COLUMN notices_ack")
                db.execute("PRAGMA user_version=9")
            endpoint = daemon.start()
            local_key, owner = connect()
            assert [row["status"] for row in ledger()["runs"]] == ["kept"]
            assert outcome_row(hub_db, first) == bound
            # The terminal read does not need this column. Simulate a failed
            # notice lookup while the existing terminal receipt is retried.
            local_db = home / "data/pilsner.db"
            with closing(sqlite3.connect(local_db)) as db, db:
                db.execute("ALTER TABLE experiment_attempts RENAME COLUMN failure_reason TO fixture_failure_reason")
            restart_hub(stack, binary, root, env, credentials, hub_db, admin, origin)
            terminal = confirm_outcome(hub_db, origin, worker, first, run_id, "completed")
            with closing(sqlite3.connect(journal)) as db:
                assert db.execute(
                    "SELECT count(*) FROM hub_workflow_outcomes WHERE run=?", (first,),
                ).fetchone() == (1,)
            with closing(sqlite3.connect(local_db)) as db, db:
                db.execute("ALTER TABLE experiment_attempts RENAME COLUMN fixture_failure_reason TO failure_reason")
            confirm_local_ack(home, first, seconds=30)
            assert terminal[3] == bound[3] and len(logs()) == 1
            print("PASS exact kept Research outcome survived Hub outage, schema 9 restart and failed notice lookup",
                  flush=True)

        def pickup(wire, change=None, review=None, *, error=False):
            operation = "schedule/hub-get" if change is None else "schedule/hub-set"
            ident = str(uuid4())
            args = {} if change is None else {"enabled": change, "reviewedRequestId": review}
            wire.send(operation, requestId=ident, scheduleId=schedule, **args)
            result = wire.receive(operation + "/response", ident, timeout=20)
            if error:
                assert result == {"requestId": ident, "error": "unavailable"}
                return
            assert result.get("scheduleId") == schedule and result["workspaceId"] == workspace, result
            assert result["targetHostId"] == endpoint["serverId"] and result["experimentId"] == experiment["id"]
            assert result["hubOrigin"] == origin and result["workerId"] == worker["id"]
            assert worker["token"] not in json.dumps(result) and local_key not in json.dumps(result)
            return result

        assert owner.server_info["hubExperimentPickup"] == 1
        if set_grant:
            set_grant(False)
            pickup(owner, error=True)
            set_grant(True)
        review = pickup(owner)
        assert not review["enabled"] and review["health"] == "disabled"
        _, other_tab = connect()
        pickup(other_tab, True, review["requestId"], error=True)
        assert pickup(owner, True, review["requestId"])["enabled"]
        pickup(owner, True, review["requestId"], error=True)
        stale = pickup(other_tab)
        assert not pickup(owner, False, pickup(owner)["requestId"])["enabled"]
        assert pickup(owner, True, pickup(owner)["requestId"])["enabled"]
        pickup(other_tab, False, stale["requestId"], error=True)
        other_tab.close()
        call("schedule/pause", scheduleId=schedule)
        paused = pickup(owner)
        assert not paused["enabled"]
        call("schedule/resume", scheduleId=schedule)
        pickup(owner, True, paused["requestId"], error=True)
        assert not pickup(owner)["enabled"]
        assert pickup(owner, True, pickup(owner)["requestId"])["enabled"]
        owner.close()
        endpoint = daemon.restart()
        local_key, owner = connect()
        assert not pickup(owner)["enabled"] and len(logs()) == 1
        print("PASS per-connection one-use review, replaced pickup, and restart defaults to disabled", flush=True)
        second, = emit("second")
        assert pickup(owner, True, pickup(owner)["requestId"])["health"] == "starting"
        end = time.monotonic() + 45
        while True:
            with closing(sqlite3.connect(hub_db)) as db:
                found = db.execute("SELECT state FROM runs WHERE id=?", (second,)).fetchone()
            if found == ("succeeded",):
                break
            assert time.monotonic() < end, (found, pickup(owner))
            time.sleep(.15)
        assert not pickup(owner)["enabled"]
        assert {item["id"] for item in wait_measurements(2)["runs"]} == {
            run_id, next(row["experimentRunId"] for row in logs() if row["experimentRunId"] != run_id)}
        third, = emit("over-limit")
        connector()
        with closing(sqlite3.connect(hub_db)) as db:
            status_by_id = dict(db.execute("SELECT id,state FROM runs"))
        assert status_by_id[second] == "succeeded" and status_by_id[third] == "interrupted"
        assert len(logs()) == 2 and len(ledger()["runs"]) == 2
        with closing(sqlite3.connect(home / "data/pilsner.db")) as db:
            assert db.execute("SELECT count(*) FROM agents").fetchone() == (0,)
        print("PASS owner-enabled pickup admitted Hub delivery without an agent and stopped at the finite cap", flush=True)

        if managed is not None:
            exercise_managed_swarm(
                call=call, http=http, origin=origin, org=org, admin=admin, worker_path=worker_path,
                worker=worker, hub_db=hub_db, credentials=credentials, workspace=workspace,
                host=endpoint["serverId"], experiment=experiment["id"], target=target, ledger=ledger,
                wait_measurements=wait_measurements, set_grant=set_grant, mint_approval=mint_approval,
                approval_exists=approval_exists)

        if managed is None:
            # One reviewed transfer must never enter the normal worker queue,
            # and accepting the launch cannot release the dependent step.
            single = call("schedule/create", name="Swarm measurement", cadence={"type": "every", "everyMs": 3600000},
                          maxRuns=1, expiresIn="1d", target={"type": "experiment", "experimentId": experiment["id"],
                          "workspaceId": workspace, "targetHostId": endpoint["serverId"]})["schedule"]["id"]
            named = "swarm-measure"
            path = org + "/triggers/" + named
            fixed = {**target, "schedule_id": single}
            document = {"name": named, "on": {"manual.run": {}},
                        "run": {"target": {"workspace": workspace}, "experiment_schedule": fixed}}
            http(origin, path, admin, json.dumps(document), method="PUT", headers={"If-Match": "0"})
            request = {"delivery_key": "one-swarm-attempt",
                       "reviewed_research": {"target": fixed, "workspace": workspace, "revision": 1}}
            offer = http(origin, path + "/swarm-offer", admin, request, status=201)["offer"]
            assert http(origin, path + "/swarm-offer", admin, request, status=201)["offer"] == offer
            assert claim({"x-pilsner-experiment-schedules": single}) is None
            pin = {"hubOrigin": origin, "runId": offer["run_id"], "workspaceId": workspace, "workerId": worker["id"],
                   "scheduleId": single, "trigger": named, "revision": 1, "expiresMs": offer["expires_ms"]}
            graph = {"id": "swarm_" + str(uuid4()), "workspaceId": workspace, "ownerId": "local-owner",
                     "title": "One reviewed Hub measurement", "autoApproveThrough": 2, "evaluatorRequired": False,
                     "createdAt": "client", "updatedAt": "client", "nodes": [
                         {"id": "measure", "kind": "experiment", "title": "Check", "maxAttempts": 1, "riskClass": "r2",
                          "topology": "hub", "experimentId": experiment["id"], "hostId": endpoint["serverId"], "hubMeasurement": pin},
                         {"id": "next", "kind": "analysis", "title": "Follow up", "maxAttempts": 1, "riskClass": "r0",
                          "dependsOn": ["measure"], "topology": "local"}]}
            def swarm(method, **fields):
                return call("workspace.swarm." + method + ".request", **fields)

            saved = swarm("create", definition=graph)["swarm"]
            assert saved["nodes"][0]["hubMeasurement"] == pin
            identity = {"swarmId": saved["id"]}
            before = swarm("inspect", **identity)
            policy = {**before["policy"], "hostAllowlist": [endpoint["serverId"]]}
            revision = swarm("policy.update", **identity, policy=policy,
                             expectedPolicyRevision=before["policyRevision"])["policyRevision"]
            started = swarm("control", **identity, expectedPolicyRevision=revision, action="run",
                            idempotencyKey=str(uuid4()))
            scope = {**identity, "runId": started["runId"]}
            assert swarm("inspect", **scope)["dispatchableAttemptIds"] == []
            previous, = [r for r in ledger()["runs"] if r["status"] == "paused"]
            assert call("workspace.experiment.decision.request", runId=previous["id"], decision="keep",
                        reason="Finish prior review before claiming the transfer", idempotencyKey=str(uuid4()))["applied"]
            pending = swarm("inspect", **scope)
            attempt, = pending["attempts"]
            assert pending["dispatchableAttemptIds"] == [attempt["id"]], pending
            op = dict(**scope, nodeId="measure", attemptId=attempt["id"],
                      expectedRunRevision=pending["runs"][0]["revision"], expectedPolicyRevision=revision,
                      operation={"action": "dispatch"}, idempotencyKey=str(uuid4()))
            first = swarm("node", **op)
            assert first["accepted"] and swarm("node", **op)["revision"] == first["revision"]
            try:
                measured = wait_measurements(3)
            except AssertionError as error:
                with closing(sqlite3.connect(hub_db)) as db:
                    state = db.execute("SELECT state,attempts FROM runs WHERE id=?", (offer["run_id"],)).fetchone()
                attempts = swarm("inspect", **scope)["attempts"]
                history = call("schedule/logs", scheduleId=single)["runs"]
                raise AssertionError((state, [(a["status"], a.get("failureReason")) for a in attempts],
                                      [row["status"] for row in history])) from error
            hub_log, = call("schedule/logs", scheduleId=single)["runs"]
            exact = hub_log["experimentRunId"]
            assert next(r for r in measured["runs"] if r["id"] == exact)["status"] == "paused"
            assert len(swarm("inspect", **scope)["attempts"]) == 1
            owner.close()
            endpoint = daemon.restart()
            local_key, owner = connect()
            recovered = swarm("inspect", **scope)
            assert len(recovered["attempts"]) == 1 and recovered["attempts"][0]["status"] == "running"
            [item] = reviews()
            assert item["subjectId"] == experiment["id"] and item["runId"] == exact
            assert swarm("node", **op)["revision"] == first["revision"]
            assert call("workspace.experiment.decision.request", runId=exact, decision="keep",
                        reason="Keep verified Hub measurement", idempotencyKey=str(uuid4()))["applied"]
            final = swarm("inspect", **scope)
            assert {a["nodeId"]: a["status"] for a in final["attempts"]} == {"measure": "completed", "next": "queued"}, final
            assert not reviews(), "a kept measurement must leave the inbox"
            assert len(call("schedule/logs", scheduleId=single)["runs"]) == 1
            with closing(sqlite3.connect(hub_db)) as db:
                result = db.execute("SELECT state, attempts FROM runs WHERE id=?", (offer["run_id"],)).fetchone()
            assert result == ("succeeded", 1), result
            print("PASS one-use Hub Swarm measurement, restart without replay and join only after Keep", flush=True)


if __name__ == "__main__":
    assert os.environ.get("PILSNER_OFFLINE") == "1"
    with tempfile.TemporaryDirectory(prefix="hub-experiment-") as tmp:
        binary, *managed = [Path(value).resolve(strict=True) for value in sys.argv[1:]]
        assert len(managed) in (0, 2), "pass managed host and Enterprise CLI together"
        exercise(binary, Path(tmp), managed or None)
