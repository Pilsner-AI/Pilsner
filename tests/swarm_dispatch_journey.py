#!/usr/bin/env python3
"""Exercise the actual swarm dispatch, evaluation and receipt paths on loopback."""
from contextlib import ExitStack, closing
import hashlib
import json
import os
import sqlite3
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


def exercise(binary, base):
    repo, home = base / "project", base / "host"
    home.mkdir(mode=0o700)
    repo.mkdir()
    env = {"PATH": os.defpath, "HOME": str(home), "TMPDIR": str(base), "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
    (repo / "README.md").write_text("experiment\n")
    for args in [("init", "-q"), ("add", "."), ("-c", "user.name=Fixture", "-c",
                 "user.email=fixture@example.invalid", "commit", "-qm", "fixture")]:
        subprocess.run(["git", *args], check=True, timeout=15, cwd=repo, env=env)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            **{k: {"disabled": True, "probe": False} for k in
               ("claude", "codex", "copilot", "opencode", "omp", "pi")},
            "mock": {"adapter": "mock", "probe": False, "defaultModel": "e2e-fast-stream",
                     "models": [{"id": "e2e-fast-stream", "label": "Fixture", "isDefault": True},
                                {"id": "one-minute-stream", "label": "Long fixture"}]},
        },
    }))

    def cli(*args):
        return json.loads(subprocess.check_output([binary, "--json", "--home", home, *args],
                                                 timeout=20, cwd=repo, env=env))

    with ExitStack() as stack:
        daemon = stack.enter_context(FixtureHost(binary, home, env))
        endpoint = daemon.start()

        def connect():
            token = (home / "runtime/local-credential").read_text().strip()
            return stack.enter_context(Wire(endpoint["listen"], token, str(uuid4())))

        ws = cli("workspace", "create", repo)["id"]
        agent = cli("rpc", "agent.create", json.dumps({"workspaceId": ws, "provider": "mock",
                                                      "title": "Isolated worker"}))["id"]
        wire = connect()

        def call(method, *, refusal=None, **data):
            request_id = str(uuid4())
            prefix = "workspace." if method.startswith("experiment.") else "workspace.swarm."
            wire.send(prefix + method + ".request", requestId=request_id, **data)
            kind = "rpc_error" if refusal else prefix + method + ".response"
            response = wire.receive(kind, request_id, timeout=12)
            if refusal:
                assert refusal in response["error"], response
            response.pop("requestId", None)
            return response

        def wait_for(read, condition):
            end = time.monotonic() + 20
            while True:
                current = read()
                if condition(current):
                    return current
                assert time.monotonic() < end, current
                time.sleep(.1)

        def node(name, **changes):
            return {"id": name, "title": name, "kind": "analysis", "dependsOn": [], "topology": "local",
                    "riskClass": "r0", "maxAttempts": 2, "requiredArtifacts": [], **changes}

        def create(nodes, *, review=False):
            graph = {"id": "swarm_" + str(uuid4()), "ownerId": "untrusted", "workspaceId": ws,
                     "title": "Local dispatch", "autoApproveThrough": 2, "evaluatorRequired": review,
                     "createdAt": "client-time", "updatedAt": "client-time", "nodes": nodes}
            saved = call("create", definition=graph)["swarm"]
            assert saved["ownerId"] == "local-owner" and saved["createdAt"] != "client-time"
            return saved["id"]

        def target(snapshot, name):
            run = snapshot["runs"][0]
            attempt, = [a for a in snapshot["attempts"] if a["nodeId"] == name]
            return dict(runId=run["id"], swarmId=run["swarmId"], nodeId=name, attemptId=attempt["id"],
                        expectedRunRevision=run["revision"], expectedPolicyRevision=snapshot["policyRevision"],
                        idempotencyKey=str(uuid4()))

        def start(graph, policy_revision=1):
            fields = dict(swarmId=graph, action="run", idempotencyKey=str(uuid4()),
                          expectedPolicyRevision=policy_revision)
            run = call("control", **fields)
            assert call("control", **fields) == run
            return run

        first = create([node("analyze", agentId=agent, provider="mock", prompt="Reply with fixture result.",
                             requiredArtifacts=["summary"]), node("join", dependsOn=["analyze"])], review=True)
        policy = {"providerAllowlist": ["mock"], "hostAllowlist": [], "networkAllowed": False,
                  "externalDestinations": [], "requireTwoPersonR3": True}
        changes = dict(swarmId=first, policy=policy, expectedPolicyRevision=1)
        assert call("policy.update", **changes)["policyRevision"] == 2
        call("policy.update", refusal="stale", **changes)
        launched = start(first, 2)
        inspect = lambda: call("inspect", swarmId=first)
        pending = inspect()
        assert len(pending["attempts"]) == 1
        assert pending["canReassign"] is True
        alternate = cli("rpc", "agent.create", json.dumps({"workspaceId": ws, "provider": "mock",
                                                            "title": "Alternate worker"}))["id"]
        transfer = dict(**target(pending, "analyze"), operation={
            "action": "reassign", "agentId": alternate, "reason": "Initial worker is busy"})
        transferred = call("node", **transfer)
        assert call("node", **transfer) == transferred
        call("node", refusal="revision is stale", **target(pending, "analyze"), operation={"action": "dispatch"})
        pending = inspect()
        assert pending["swarm"]["nodes"][0]["agentId"] == alternate
        assert call("list", workspaceId=ws)["swarms"][0]["nodes"][0]["agentId"] == agent
        assert pending["attempts"][0]["id"] == transfer["attemptId"]
        command = dict(**target(pending, "analyze"), operation={"action": "dispatch"})
        receipt = call("node", **command)
        assert call("node", **command) == receipt
        call("node", refusal="different action", **{**command, "operation": {"action": "handoff", "summary": "fake"}})
        measured = wait_for(inspect, lambda s: s["attempts"][0]["status"] in ("waiting_evidence", "failed"))
        assert measured["attempts"][0]["status"] == "waiting_evidence", measured
        with closing(sqlite3.connect((home / "data/pilsner.db").as_uri() + "?mode=ro", uri=True)) as db:
            destination = db.execute(
                "SELECT o.agent_id, o.state FROM send_outcomes o JOIN operations r ON o.message_id=r.resource_id "
                "WHERE r.kind='swarm_message' AND r.key=?", ("swarm-agent-v1:" + transfer["attemptId"],)).fetchall()
            assert destination == [(alternate, "completed")], destination
            assert db.execute("SELECT COUNT(*) FROM send_outcomes WHERE agent_id=?", (agent,)).fetchone() == (0,)
        print("PASS: reassignment preserves the template, rejects stale dispatch and routes once to the replacement")
        call("node", refusal="revision is stale", **{**command, "idempotencyKey": str(uuid4())})
        content = "Reviewed local fixture"
        evidence = dict(**target(measured, "analyze"), operation={
            "action": "submitArtifact", "kind": "summary", "title": "Summary", "content": content,
            "digest": "spoofed", "provenance": "other"})
        saved = call("node", **evidence)
        assert call("node", **evidence) == saved
        ready = inspect()
        artifact, = ready["artifacts"]
        assert artifact["digest"] == "sha256:" + hashlib.sha256(content.encode()).hexdigest()
        assert artifact["provenance"] == "local-owner" and artifact["attemptId"] == command["attemptId"]
        call("node", **target(ready, "analyze"), operation={"action": "decideEvaluation",
             "rubric": "Fixture review", "passed": False, "reason": "Blocked for an independent review."})
        blocked = inspect()
        assert len(blocked["attempts"]) == 1
        evaluation, = blocked["evaluations"]
        reason = {"action": "override", "reason": "Verified the local fixture and its output."}
        call("node", refusal="exact failed", **target(blocked, "analyze"), operation={**reason, "evaluationId": "foreign"})
        call("node", **target(blocked, "analyze"), operation={**reason, "evaluationId": evaluation["id"]})
        advanced = inspect()
        assert advanced["evaluations"][0]["overridden"]
        assert {a["nodeId"]: a["status"] for a in advanced["attempts"]} == {"analyze": "completed", "join": "queued"}
        print("PASS: one scoped agent dispatch, evidence integrity, blocking evaluation, exact override and DAG advance")

        active_agent = cli("rpc", "agent.create", json.dumps({"workspaceId": ws, "provider": "mock",
                           "model": "one-minute-stream", "title": "Exact interrupt fixture"}))["id"]

        def native_send(prompt):
            key = str(uuid4())
            wire.send("pilsner.request", action="agent.send.scoped", requestId=key, idempotencyKey=key,
                      args={"args": {"id": active_agent, "prompt": prompt, "activeTurnBehavior": "queue"}})
            return wire.receive("pilsner.response", key, timeout=15)["result"]["messageId"]

        def background():
            key = str(uuid4())
            wire.send("agent.background_work.list.request", requestId=key, agentId=active_agent)
            return wire.receive("agent.background_work.list.response", key, timeout=5)["items"]

        def outcomes():
            with closing(sqlite3.connect((home / "data/pilsner.db").as_uri() + "?mode=ro", uri=True)) as db:
                return dict(db.execute("SELECT message_id,state FROM send_outcomes WHERE agent_id=?", (active_agent,)))

        background_prompt = native_send("Please start a background shell command for 60000ms.")
        wait_for(outcomes, lambda rows: rows.get(background_prompt) == "completed")
        jobs = wait_for(background, bool)

        def new_owned_turn(label):
            graph = create([node(label, agentId=active_agent, provider="mock", prompt="Stream the exact owned turn.")])
            call("policy.update", swarmId=graph, policy=policy, expectedPolicyRevision=1)
            started = start(graph, 2)
            read = lambda: call("inspect", swarmId=graph)
            command = dict(**target(read(), label), operation={"action": "dispatch"})
            reply = call("node", **command)
            return graph, started["runId"], read, command, reply

        exact_graph, exact_run, exact_inspect, exact_command, exact_reply = new_owned_turn("active-owned")
        exact_rows = wait_for(outcomes, lambda rows: any(k.startswith("msg_swarm_") and v == "running" for k, v in rows.items()))
        exact_message, = [k for k in exact_rows if k.startswith("msg_swarm_")]
        sibling = native_send("Keep this independent user turn running.")

        def emergency(graph, run, read):
            return {"swarmId": graph, "runId": run, "action": "emergencyStop",
                    "expectedRunRevision": read()["runs"][0]["revision"], "expectedPolicyRevision": 2,
                    "idempotencyKey": str(uuid4())}

        stop = emergency(exact_graph, exact_run, exact_inspect)
        assert call("control", **stop)["status"] == "canceled"
        wait_for(outcomes, lambda rows: rows.get(exact_message) == "cancelled" and rows.get(sibling) == "running")
        assert call("node", **exact_command) == exact_reply
        assert call("control", **stop)["status"] == "canceled"
        assert outcomes()[sibling] == "running" and background() == jobs

        pending_graph, pending_run, pending_read, _, _ = new_owned_turn("pending-owned")
        pending_rows = wait_for(outcomes, lambda rows: any(k.startswith("msg_swarm_") and k != exact_message and v == "queued" for k, v in rows.items()))
        pending_message, = [k for k in pending_rows if k.startswith("msg_swarm_") and k != exact_message]
        call("control", **emergency(pending_graph, pending_run, pending_read))
        wait_for(outcomes, lambda rows: rows.get(pending_message) == "withdrawn")
        assert outcomes()[sibling] == "running" and background() == jobs
        print("PASS: exact owned turn stops, sibling starts, stale replay is inert and native background work survives")

        def control(snapshot, action, refusal=None):
            return call("control", swarmId=first, runId=launched["runId"], action=action,
                        expectedRunRevision=snapshot["runs"][0]["revision"], expectedPolicyRevision=2,
                        idempotencyKey=str(uuid4()), refusal=refusal)

        assert control(advanced, "pause")["status"] == "paused"
        control(advanced, "resume", "stale")
        assert control(inspect(), "resume")["status"] == "running"
        assert control(inspect(), "emergencyStop")["status"] == "canceled"
        control(inspect(), "resume", "terminal")
        wire.close()
        endpoint = daemon.restart()
        wire = connect()
        assert call("node", **command) == receipt
        assert inspect()["runs"][0]["status"] == "canceled"
        assert len(inspect()["artifacts"]) == 1
        print("PASS: pause, stale refusal, resume, emergency stop and idempotent replay after restart")

        exp = {"id": "exp_" + str(uuid4()), "workspaceId": ws, "ownerId": "local-owner",
               "title": "Bound metric", "objective": "Count bytes", "hypothesis": "",
               "baselineCommit": "HEAD", "targetHostId": endpoint["serverId"], "topology": "local",
               "allowedPaths": ["README.md"], "allowedCommands": ["pilsner:source-bytes"], "providerAllowlist": [],
               "budget": {"wallClockSeconds": 60, "providerBudgetCents": 0, "computeSeconds": 60,
                          "maxAttempts": 1, "maxArtifactBytes": 65536},
               "evaluator": {"command": "pilsner:source-bytes", "metricName": "bytes", "direction": "lowerIsBetter",
                             "targetValue": None, "tolerance": None, "version": "1", "protectedPaths": []},
               "createdAt": "now", "updatedAt": "now"}
        exp_id = call("experiment.create", definition=exp)["experiment"]["id"]
        graph = create([node("measure", kind="experiment", experimentId=exp_id),
                        node("release", dependsOn=["measure"], riskClass="r3")])
        start(graph)
        current = lambda: call("inspect", swarmId=graph)
        launch = dict(**target(current(), "measure"), operation={"action": "dispatch"})
        event = call("node", **launch)
        assert call("node", **launch) == event
        ledger = wait_for(lambda: call("experiment.inspect", experimentId=exp_id), lambda s: s["metrics"])
        assert len(ledger["runs"]) == len(ledger["attempts"]) == len(ledger["metrics"]) == 1
        assert ledger["metrics"][0]["value"] == "11" and ledger["runs"][0]["status"] == "paused"
        assert len(current()["attempts"]) == 1 and not current()["approvals"]
        wire.close()
        endpoint = daemon.restart()
        wire = connect()
        assert call("node", **launch) == event
        restored = call("experiment.inspect", experimentId=exp_id)
        assert restored["metrics"] == ledger["metrics"] and restored["attempts"] == ledger["attempts"]
        assert len(current()["attempts"]) == 1 and not current()["approvals"]
        call("experiment.decision", runId=ledger["runs"][0]["id"], decision="keep",
             reason="Check the exact measured input", idempotencyKey=str(uuid4()))
        approval = wait_for(current, lambda s: s["approvals"])
        pending, = approval["approvals"]
        assert pending["status"] == "pending" and pending["nodeId"] == "release"
        call("approval.decide", approvalId=pending["id"], decision="approved", reason="Self approval",
             **target(approval, "release"), refusal="cannot approve your own")
        assert current()["approvals"][0]["status"] == "pending"
        print("PASS: experiment measured once, restart preserves review, Keep releases R3 for another operator")

        stopping = create([node("measure", kind="experiment", experimentId=exp_id)])
        start(stopping)
        read_stop = lambda: call("inspect", swarmId=stopping)
        task = target(read_stop(), "measure")
        call("node", **task, operation={"action": "dispatch"})
        def latest():
            return call("experiment.inspect", experimentId=exp_id)["runs"][0]
        review = wait_for(latest, lambda r: r["id"] != ledger["runs"][0]["id"] and r["status"] == "paused")
        wire.close()
        endpoint = daemon.restart()
        wire = connect()
        call("control", action="cancel", **{k: v for k,v in target(read_stop(), "measure").items()
                                            if k not in ("nodeId", "attemptId")})
        assert latest()["id"] == review["id"] and latest()["status"] == "canceled"
        assert read_stop()["runs"][0]["status"] == "canceled"
        print("PASS: cancel after restart releases only the linked experiment without another evaluation")


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 2:
        sys.exit("Use python3 -B tests/swarm_dispatch_journey.py PILSNER")
    with tempfile.TemporaryDirectory(prefix="swarm-dispatch-") as tmp:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(tmp))
