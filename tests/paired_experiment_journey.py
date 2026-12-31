#!/usr/bin/env python3
"""Qualify experiment permissions through real Rust host links on loopback."""

import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import selectors
import subprocess
import tempfile
import time
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire
from paired_route_wire_journey import CLOSED, OPENED, closed, hello, open_error, opening, receive_frame, text


EXP = "workspace.experiment."
ROAM = "workspace.collaboration."
SWARM = "workspace.swarm."


def exercise(binary, root, *, swarm_only=False, grant_only=False, run_creation_only=False,
             draft_creation_only=False, cross_host=False, paired_agents=False):
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    def cli(home, *args, source=None):
        run = subprocess.run([binary, "--home", home, "--json", *args], input=source,
                             text=True, capture_output=True, env=env, cwd=root, timeout=20)
        assert run.returncode == 0, f"Fixture CLI failed: {args[:2]}: {run.stderr}"
        return json.loads(run.stdout)

    def git_checkout(label, *, count=0, size=0):
        directory = root / label
        directory.mkdir()
        (directory / "README.md").write_text("hello paired\n", encoding="utf-8")
        if count:
            inputs = directory / "inputs"
            inputs.mkdir()
            for index in range(count):
                (inputs / f"file-{index}").write_bytes(b"x" * size)
        for args in [("init", "-q"), ("add", "."), ("-c", "user.name=Fixture", "-c",
                     "user.email=fixture@example.invalid", "commit", "-qm", "Fixture baseline")]:
            subprocess.run(["git", *args], cwd=directory, env=env, check=True, timeout=5)
        return directory

    def call(wire, kind, **fields):
        ident = str(uuid4())
        wire.send(kind + ".request", requestId=ident, **fields)
        response_kind = ROAM + "membership" if kind in {ROAM + "membership.revoke", ROAM + "membership.update"} else kind
        return wire.receive(response_kind + ".response", ident, timeout=10)

    def send_routed(wire, route, kind, *, request_id=None, **fields):
        ident = request_id or str(uuid4())
        text(wire, route, {"type": "session", "message": {
            "type": kind + ".request", "requestId": ident, **fields,
        }})
        return ident

    def receive_routed(wire, route, kind, ident, *, error=None):
        message = receive_frame(wire, route, timeout=12)["message"]
        assert message["payload"]["requestId"] == ident, message
        if error:
            assert message["type"] == "rpc_error" and message["payload"]["code"] == error, message
        else:
            assert message["type"] == kind + ".response", message
        return message["payload"]

    def routed(wire, route, kind, *, error=None, request_id=None, **fields):
        ident = send_routed(wire, route, kind, request_id=request_id, **fields)
        return receive_routed(wire, route, kind, ident, error=error)

    def connect(wire, server_id, scope, *, allowed):
        deadline = time.monotonic() + 15
        while True:
            rid = opening(wire, server_id, scope)
            try:
                route = wire.receive(OPENED, rid, timeout=12)["routeId"]
                break
            except AssertionError as error:
                reply = error.args[0]
                if not isinstance(reply, dict) or reply.get("payload", {}).get("code") != "host_offline":
                    raise
                assert time.monotonic() < deadline, reply
                time.sleep(0.15)
        hello(wire, route)
        info = receive_frame(wire, route, timeout=12)["message"]["payload"]
        assert info["serverId"] == server_id and (info.get("experimentLaunchReceipts") == 1) == allowed, info
        assert (info.get("experimentSweeps") == 1) == allowed, info
        assert (info.get("pairedSwarm") == 1) == allowed, info
        assert (info.get("pairedSwarmRetry") == 1) == allowed, info
        assert (info.get("pairedSwarmDispatch") == 1) == allowed, info
        assert (info.get("pairedSwarmRunCreation") == 1) == allowed, info
        assert (info.get("pairedSwarmDraftCreation") == 1) == allowed, info
        return route

    with ExitStack() as stack:
        relay = stack.enter_context(subprocess.Popen(
            [binary.with_name("pilsner-relay"), "--listen", "127.0.0.1:0"],
            stderr=subprocess.PIPE, text=True, env=env))
        stack.callback(lambda: relay.poll() is None and relay.terminate())
        with selectors.DefaultSelector() as ready:
            ready.register(relay.stderr, selectors.EVENT_READ)
            assert ready.select(timeout=10), "Relay did not start"
            relay_endpoint = relay.stderr.readline().split()[-1]
        assert relay_endpoint.startswith("127.0.0.1:")

        def owner_wire(home, record, label):
            token = (home / "runtime/local-credential").read_text().strip()
            return stack.enter_context(Wire(record["listen"], token, label))

        def host(label, **config):
            home = root / label
            home.mkdir(mode=0o700)
            (home / "config.json").write_text(json.dumps({
                "listen": "127.0.0.1:0",
                "providers": {name: {"disabled": True, "probe": False}
                              for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
                **config,
            }), encoding="utf-8")
            fixture = stack.enter_context(FixtureHost(binary, home, env))
            record = fixture.start()
            return home, fixture, record, owner_wire(home, record, label)

        manager, manager_fixture, manager_record, outer = host("manager")
        observer, _, observer_record, observe_outer = host("observer")
        target_options = {}
        if paired_agents:
            providers = {name: {"disabled": True, "probe": False}
                         for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")}
            providers["mock"] = {"adapter": "mock", "probe": False, "defaultModel": "e2e-fast-stream",
                                 "models": [{"id": "e2e-fast-stream", "label": "Fixture", "isDefault": True}]}
            target_options["providers"] = providers
        target, target_fixture, record, owner = host("target", relayUrl="ws://" + relay_endpoint, **target_options)
        server_id = record["serverId"]
        checkout = git_checkout("authorized")
        work = cli(target, "workspace", "create", checkout)["id"]
        other = cli(target, "workspace", "create", git_checkout("separate"))["id"]
        invitation = cli(target, "host", "invite", "--interact")["invitation"]
        registered = cli(manager, "host", "pair", "--name", "experiment fixture", source=invitation)
        device = registered["device_id"]
        assert registered["scope"] == "interact" and registered["id"] == server_id
        unauthorized = connect(outer, server_id, "unauthorized", allowed=False)
        routed(outer, unauthorized, EXP + "list", workspaceId=work, error="unsupported_capability")
        routed(outer, unauthorized, SWARM + "list", workspaceId=work, error="unsupported_capability")

        def membership(workspace, subject, kind="device", role="editor", *, on=None):
            wire = on or owner
            invite = call(wire, ROAM + "invite.create", workspaceId=workspace, role=role)["invitation"]
            return call(wire, ROAM + "invite.accept", invitation=invite, subjectId=subject,
                        subjectKind=kind)["membership"]

        # The authenticated device identity must have the device subject kind as well as editor role.
        membership(other, device, kind="person")
        wrong_kind = connect(outer, server_id, "wrong-kind", allowed=False)
        routed(outer, wrong_kind, EXP + "list", workspaceId=other, error="unsupported_capability")
        grant = membership(work, device)
        assert (grant["workspaceId"], grant["subjectId"], grant["role"]) == (work, device, "editor")
        route = connect(outer, server_id, "editor", allowed=True)
        assert routed(outer, route, EXP + "list", workspaceId=work)["experiments"] == []
        routed(outer, route, EXP + "list", workspaceId=other, error="host_operation_failed")

        observer_invite = cli(target, "host", "invite")["invitation"]
        observe_device = cli(observer, "host", "pair", "--name", "observe fixture", source=observer_invite)["device_id"]
        membership(work, observe_device)
        observe_route = connect(observe_outer, server_id, "observe", allowed=False)
        routed(observe_outer, observe_route, EXP + "list", workspaceId=work, error="unsupported_capability")
        routed(observe_outer, observe_route, SWARM + "list", workspaceId=work, error="unsupported_capability")

        if paired_agents:
            from paired_agent_journey import exercise_agents
            source_work = cli(manager, "workspace", "create", git_checkout("source"))["id"]
            agent = cli(target, "rpc", "agent.create", json.dumps({
                "workspaceId": work, "provider": "mock", "title": "Destination work",
            }))["id"]
            exercise_agents(call, outer, owner, source_work, manager_record["serverId"], work, server_id,
                            agent, grant, lambda: owner_wire(manager, manager_fixture.start(), "restored-source"),
                            manager_fixture.crash, target, manager,
                            lambda kind, **fields: routed(outer, route, SWARM + kind, **fields))
            return

        if cross_host:
            source_checkout = git_checkout("source")
            source_work = cli(manager, "workspace", "create", source_checkout)["id"]
            exercise_cross_host(
                call, outer, owner, source_work, manager_record["serverId"], work, server_id, device, grant,
                lambda: owner_wire(manager, manager_fixture.start(), "source-restored"),
                manager_fixture.crash,
                lambda: owner_wire(target, target_fixture.start(), "destination-restored"),
                target_fixture.crash,
                lambda path: subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=path,
                                                     env=env, text=True, timeout=5).strip(),
                source_checkout, checkout,
            )
            return

        graph = {"id": "swarm_" + str(uuid4()), "ownerId": "local-owner", "workspaceId": work,
                 "title": "Paired controls", "autoApproveThrough": 2, "evaluatorRequired": False,
                 "createdAt": "fixture", "updatedAt": "fixture",
                 "nodes": [{"id": "review", "title": "Review", "kind": "analysis", "dependsOn": [],
                            "topology": "local", "riskClass": "r0", "maxAttempts": 1, "requiredArtifacts": []}]}
        swarm = call(owner, SWARM + "create", definition=graph)["swarm"]["id"]
        routed(outer, route, SWARM + "list", workspaceId=other, error="host_operation_failed")
        assert [item["id"] for item in routed(outer, route, SWARM + "list", workspaceId=work)["swarms"]] == [swarm]
        routed(outer, route, SWARM + "create", definition=graph, error="unsupported_capability")
        started = call(owner, SWARM + "control", swarmId=swarm, action="run", idempotencyKey=str(uuid4()))
        selected = {"swarmId": swarm, "runId": started["runId"]}
        snapshot = routed(outer, route, SWARM + "inspect", **selected)
        assert snapshot.get("canReassign") is not True and snapshot["runId"] == started["runId"]
        command = {**selected, "expectedRunRevision": started["revision"],
                   "expectedPolicyRevision": started["policyRevision"], "idempotencyKey": str(uuid4())}
        routed(outer, route, SWARM + "control", action="run", **command, error="unsupported_capability")
        for action, status in [("pause", "paused"), ("resume", "running"), ("emergencyStop", "canceled")]:
            result = routed(outer, route, SWARM + "control", action=action, **command)
            assert result["status"] == status and result["revision"] > command["expectedRunRevision"], result
            replay = routed(outer, route, SWARM + "control", action=action, **command)
            assert replay["revision"] == result["revision"] and replay["status"] == status, replay
            command["idempotencyKey"] = str(uuid4())
            routed(outer, route, SWARM + "control", action=action, **command, error="host_operation_failed")
            command["expectedRunRevision"] = result["revision"]
        assert call(owner, SWARM + "inspect", **selected)["runs"][0]["status"] == "canceled"

        definition = {
            "id": "exp_" + str(uuid4()), "workspaceId": work, "ownerId": "local-owner",
            "title": "Paired fixture", "objective": "Count committed bytes", "hypothesis": "", "baselineCommit": "HEAD",
            "targetHostId": server_id, "topology": "local", "allowedPaths": ["README.md"],
            "allowedCommands": ["pilsner:source-bytes"], "providerAllowlist": [],
            "budget": {"wallClockSeconds": 30, "providerBudgetCents": 0, "computeSeconds": 30,
                       "maxAttempts": 3, "maxArtifactBytes": 65536},
            "evaluator": {"command": "pilsner:source-bytes", "metricName": "bytes", "direction": "lowerIsBetter",
                          "targetValue": None, "tolerance": None, "version": "v1", "protectedPaths": []},
            "createdAt": "2026-12-29T00:00:00Z", "updatedAt": "2026-12-29T00:00:00Z",
        }
        if draft_creation_only:
            experiment = call(owner, EXP + "create", definition=definition)["experiment"]
            node = {**graph["nodes"][0], "kind": "experiment", "title": "Count bytes",
                    "experimentId": experiment["id"], "hostId": server_id}
            source = call(owner, SWARM + "create", definition={
                **graph, "id": "swarm_" + str(uuid4()), "nodes": [node],
            })["swarm"]["id"]
            snapshot = call(owner, SWARM + "inspect", swarmId=source)
            assert snapshot["canOfferPairedDraft"] and not snapshot["policy"].get("allowPairedDraftCreation")
            assert "pairedDraft" not in routed(outer, route, SWARM + "inspect", swarmId=source)
            request = dict(version=1, workspaceId=work, sourceSwarmId=source, targetHostId=server_id,
                           expectedPolicyRevision=snapshot["policyRevision"],
                           expectedDefinitionDigest="0" * 64, title="Operator measurement draft",
                           idempotencyKey=str(uuid4()))
            routed(outer, route, SWARM + "draft", error="host_operation_failed", **request)
            update = dict(swarmId=source, expectedPolicyRevision=snapshot["policyRevision"],
                          policy={**snapshot["policy"], "hostAllowlist": [server_id],
                                  "allowPairedDraftCreation": True})
            routed(outer, route, SWARM + "policy.update", error="unsupported_capability", **update)
            updated = call(owner, SWARM + "policy.update", **update)
            offer = routed(outer, route, SWARM + "inspect", swarmId=source)["pairedDraft"]
            assert offer["baselineCommit"] == experiment["baselineCommit"] and offer["metric"] == "bytes"
            assert offer["targetHostId"] == server_id and offer["experimentId"] == experiment["id"]
            assert offer["policyRevision"] == updated["policyRevision"]
            request.update(expectedPolicyRevision=offer["policyRevision"],
                           expectedDefinitionDigest=offer["definitionDigest"])
            routed(observe_outer, observe_route, SWARM + "draft", error="unsupported_capability", **request)
            for changed in (dict(expectedPolicyRevision=1), dict(expectedDefinitionDigest="f" * 64),
                            dict(workspaceId=other), dict(targetHostId=manager_record["serverId"])):
                routed(outer, route, SWARM + "draft", error="host_operation_failed", **{**request, **changed})
            routed(outer, route, SWARM + "draft", error="unsupported_capability", **request, nodes=[node])
            result = routed(outer, route, SWARM + "draft", **request)
            saved, receipt = result["swarm"], result["receipt"]
            assert receipt["idempotencyKey"] == request["idempotencyKey"] and receipt["sourceSwarmId"] == source
            assert saved["workspaceId"] == work and saved["ownerId"] == device and saved["title"] == request["title"], saved
            assert saved["budget"]["providerBudgetCents"] == 0 and saved["budget"]["maxParallel"] == 1
            assert len(saved["nodes"]) == 1 and saved["nodes"][0] == {**node, "maxAttempts": 1, "reservedCents": 0}
            duplicate = routed(outer, route, SWARM + "draft", **request)
            assert duplicate["swarm"] == saved and duplicate["receipt"] == receipt
            routed(outer, route, SWARM + "draft", error="host_operation_failed",
                   **{**request, "title": "Changed draft"})
            detail = call(owner, SWARM + "inspect", swarmId=saved["id"])
            assert detail["swarm"] == saved and detail["runs"] == [] and detail["attempts"] == []
            assert not detail["policy"].get("allowPairedDraftCreation") and detail["policy"]["hostAllowlist"] == []
            assert not detail["policy"].get("allowPairedRunCreation")
            assert call(owner, EXP + "inspect", experimentId=experiment["id"])["runs"] == []
            assert [row["id"] for row in call(owner, SWARM + "list", workspaceId=work)["swarms"]].count(saved["id"]) == 1
            disabled = call(owner, SWARM + "policy.update", swarmId=source,
                            expectedPolicyRevision=offer["policyRevision"],
                            policy={**updated["policy"], "allowPairedDraftCreation": False})
            assert "pairedDraft" not in routed(outer, route, SWARM + "inspect", swarmId=source)
            routed(outer, route, SWARM + "draft", error="host_operation_failed",
                   **{**request, "expectedPolicyRevision": disabled["policyRevision"], "idempotencyKey": str(uuid4())})
            draft_policy = call(owner, SWARM + "policy.update", swarmId=saved["id"],
                                expectedPolicyRevision=detail["policyRevision"],
                                policy={**detail["policy"], "hostAllowlist": [server_id]})
            opened = call(owner, SWARM + "control", swarmId=saved["id"], action="run",
                          expectedPolicyRevision=draft_policy["policyRevision"], idempotencyKey=str(uuid4()))
            assert opened["accepted"]
            call(owner, ROAM + "membership.revoke", workspaceId=work, subjectId=device,
                 expectedRevision=grant["revision"])
            routed(outer, route, SWARM + "draft", error="host_operation_failed", **request)
            print("PASS reviewed paired draft: opt-in, exact review, replay, no launch, owner use and revocation")
            return
        if run_creation_only:
            experiment = call(owner, EXP + "create", definition=definition)["experiment"]["id"]
            node = {**graph["nodes"][0], "kind": "experiment", "experimentId": experiment, "hostId": server_id}
            paired_graph = call(owner, SWARM + "create", definition={
                **graph, "id": "swarm_" + str(uuid4()), "nodes": [node],
            })["swarm"]["id"]
            other_client, _, _, other_wire = host("second-operator")
            invitation = cli(target, "host", "invite", "--interact")["invitation"]
            second_device = cli(other_client, "host", "pair", "--name", "second editor", source=invitation)["device_id"]
            membership(work, second_device)
            second_route = connect(other_wire, server_id, "second-operator", allowed=True)
            template = routed(outer, route, SWARM + "inspect", swarmId=paired_graph)
            update = dict(swarmId=paired_graph, expectedPolicyRevision=template["policyRevision"],
                          policy={**template["policy"], "hostAllowlist": [server_id], "allowPairedRunCreation": True})
            request = dict(swarmId=paired_graph, action="run", targetHostId=server_id,
                           expectedPolicyRevision=template["policyRevision"],
                           expectedDefinitionDigest="0" * 64, idempotencyKey=str(uuid4()))
            assert "pairedRunDefinitionDigest" not in template and "pairedRunDefinition" not in template
            routed(outer, route, SWARM + "control", error="host_operation_failed", **request)
            routed(outer, route, SWARM + "policy.update", error="unsupported_capability", **update)
            updated = call(owner, SWARM + "policy.update", **update)
            eligible = routed(outer, route, SWARM + "inspect", swarmId=paired_graph)
            digest = eligible["pairedRunDefinitionDigest"]
            assert len(digest) == 64 and updated["policyRevision"] == eligible["policyRevision"]
            assert eligible["pairedRunDefinition"] == eligible["swarm"]
            historical = call(owner, SWARM + "control", swarmId=paired_graph, action="run",
                              expectedPolicyRevision=updated["policyRevision"], idempotencyKey=str(uuid4()))
            historical_scope = {"swarmId": paired_graph, "runId": historical["runId"]}
            call(owner, SWARM + "control", **historical_scope, action="cancel",
                 expectedPolicyRevision=updated["policyRevision"], expectedRunRevision=historical["revision"],
                 idempotencyKey=str(uuid4()))
            frozen = routed(outer, route, SWARM + "inspect", **historical_scope)["swarm"]
            second_experiment = call(owner, EXP + "create", definition={
                **definition, "id": "exp_" + str(uuid4()),
            })["experiment"]["id"]
            attached = call(owner, EXP + "add_to_swarm", swarmId=paired_graph, experimentId=second_experiment)
            request["expectedPolicyRevision"] = updated["policyRevision"]
            request["expectedDefinitionDigest"] = digest
            routed(outer, route, SWARM + "control", error="host_operation_failed", **request)
            confirmed = routed(outer, route, SWARM + "inspect", **historical_scope)
            assert confirmed["swarm"] == frozen and confirmed["runId"] == historical["runId"]
            assert {n["id"] for n in frozen["nodes"]} == {node["id"]}
            assert {n["id"] for n in confirmed["pairedRunDefinition"]["nodes"]} == {node["id"], attached["nodeId"]}
            assert confirmed["pairedRunDefinitionDigest"] != digest and len(confirmed["runs"]) == 1
            request["expectedDefinitionDigest"] = confirmed["pairedRunDefinitionDigest"]
            routed(outer, route, SWARM + "control", error="host_operation_failed",
                   **{**request, "targetHostId": manager_record["serverId"]})
            routed(outer, route, SWARM + "control", error="host_operation_failed",
                   **{**request, "expectedPolicyRevision": updated["policyRevision"] - 1})
            routed(observe_outer, observe_route, SWARM + "control", error="unsupported_capability", **request)

            mixed = call(owner, SWARM + "create", definition={
                **graph, "id": "swarm_" + str(uuid4()),
                "nodes": [node, {**graph["nodes"][0], "id": "ordinary"}],
            })["swarm"]["id"]
            mixed_policy = call(owner, SWARM + "policy.update", **{**update, "swarmId": mixed})
            mixed_template = routed(outer, route, SWARM + "inspect", swarmId=mixed)
            assert "pairedRunDefinitionDigest" not in mixed_template and "pairedRunDefinition" not in mixed_template
            routed(outer, route, SWARM + "control", error="host_operation_failed",
                   **{**request, "swarmId": mixed, "expectedPolicyRevision": mixed_policy["policyRevision"]})

            same = routed(other_wire, second_route, SWARM + "inspect", swarmId=paired_graph)
            assert same["pairedRunDefinitionDigest"] == request["expectedDefinitionDigest"]
            result = routed(outer, route, SWARM + "control", **request)
            assert result["accepted"] and result["status"] == "running", result
            routed(other_wire, second_route, SWARM + "control", error="host_operation_failed", **request)
            routed(outer, route, SWARM + "control", error="host_operation_failed",
                   **{**request, "idempotencyKey": str(uuid4())})
            assert routed(outer, route, SWARM + "control", **request)["runId"] == result["runId"]
            admitted = routed(other_wire, second_route, SWARM + "inspect", swarmId=paired_graph, runId=result["runId"])
            assert {r["id"]: r["status"] for r in admitted["runs"]} == {
                historical["runId"]: "canceled", result["runId"]: "running"}
            assert len(admitted["attempts"]) == 2
            assert {a["nodeId"] for a in admitted["attempts"]} == {node["id"], attached["nodeId"]}
            assert all(a["status"] == "queued" for a in admitted["attempts"]), admitted
            assert not routed(other_wire, second_route, EXP + "inspect", experimentId=experiment)["runs"]
            call(owner, ROAM + "membership.revoke", workspaceId=work, subjectId=device,
                 expectedRevision=grant["revision"])
            routed(outer, route, SWARM + "control", error="host_operation_failed", **request)
            assert len(routed(other_wire, second_route, SWARM + "inspect", swarmId=paired_graph)["runs"]) == 2
            print("PASS paired run creation: admin opt-in, exact template/destination, queued only, actor receipts and revocation")
            return

        if grant_only:
            reviewer, _, reviewer_record, review_wire = host("reviewer")
            invite = cli(target, "host", "invite", "--interact")["invitation"]
            review_device = cli(reviewer, "host", "pair", "--name", "independent reviewer", source=invite)["device_id"]
            membership(work, review_device)
            review_route = connect(review_wire, server_id, "reviewer", allowed=True)
            experiment = call(owner, EXP + "create", definition=definition)["experiment"]["id"]
            state = call(owner, SWARM + "inspect", swarmId=swarm)
            policy = call(owner, SWARM + "policy.update", swarmId=swarm,
                          expectedPolicyRevision=state["policyRevision"],
                          policy={**state["policy"], "hostAllowlist": [server_id]})
            call(owner, EXP + "add_to_swarm", swarmId=swarm, experimentId=experiment, nodeId="review")
            launch = call(owner, SWARM + "control", swarmId=swarm, action="run",
                          idempotencyKey=str(uuid4()), expectedPolicyRevision=policy["policyRevision"])
            scope = {"swarmId": swarm, "runId": launch["runId"]}
            first_view = routed(outer, route, SWARM + "inspect", **scope)
            second_view = routed(review_wire, review_route, SWARM + "inspect", **scope)
            attempt, = first_view["dispatchableAttemptIds"]
            assert second_view["dispatchableAttemptIds"] == [attempt]
            dispatch = dict(**scope, nodeId="review", attemptId=attempt,
                            expectedRunRevision=launch["revision"], expectedPolicyRevision=launch["policyRevision"],
                            idempotencyKey=str(uuid4()), operation={"action": "dispatch"})
            ack = routed(outer, route, SWARM + "node", **dispatch)
            routed(review_wire, review_route, SWARM + "node", error="host_operation_failed", **dispatch)
            assert routed(outer, route, SWARM + "node", **dispatch)["revision"] == ack["revision"]
            run_id = "exprun_swarm_" + attempt
            deadline = time.monotonic() + 30
            while True:
                ledger = routed(review_wire, review_route, EXP + "inspect", experimentId=experiment)
                if ledger["metrics"]:
                    break
                assert time.monotonic() < deadline, ledger
                time.sleep(0.1)
            assert [(r["id"], r["status"], r["attemptCount"]) for r in ledger["runs"]] == [(run_id, "paused", 1)]

            # A SIGKILL while a result awaits decision removes the live observer.
            target_fixture.crash()
            record = target_fixture.start()
            owner = owner_wire(target, record, "grant-target-restored")
            outer = owner_wire(manager, manager_record, "grant-source-restored")
            route = connect(outer, server_id, "grant-source-restored", allowed=True)
            review_wire = owner_wire(reviewer, reviewer_record, "reviewer-restored")
            review_route = connect(review_wire, server_id, "reviewer-restored", allowed=True)
            recovered = routed(review_wire, review_route, EXP + "inspect", experimentId=experiment)
            for field in ("runs", "attempts", "metrics", "artifacts"):
                assert recovered[field] == ledger[field], (field, ledger[field], recovered[field])
            assert routed(outer, route, SWARM + "node", **dispatch)["revision"] == ack["revision"]
            changed = call(owner, ROAM + "membership.update", workspaceId=work, subjectId=device,
                           expectedRevision=grant["revision"], role="viewer")["membership"]
            regranted = call(owner, ROAM + "membership.update", workspaceId=work, subjectId=device,
                             expectedRevision=changed["revision"], role="editor")["membership"]
            assert regranted["revision"] != grant["revision"]
            routed(outer, route, SWARM + "node", error="host_operation_failed", **dispatch)
            review = dict(runId=run_id, reason="Review measured source size", idempotencyKey=str(uuid4()))
            routed(review_wire, review_route, EXP + "decision", decision="keep", error="host_operation_failed", **review)
            assert cli(target, "host", "revoke", device)["revoked"] is True
            routed(review_wire, review_route, EXP + "decision", decision="keep", error="host_operation_failed", **review)
            discarded = routed(review_wire, review_route, EXP + "decision", decision="discard", **review)
            assert discarded["applied"] and discarded["decision"]["actorId"] == review_device, discarded
            final = routed(review_wire, review_route, SWARM + "inspect", **scope)
            assert [(a["id"], a["status"]) for a in final["attempts"]] == [(attempt, "failed")], final

            # A new claim made by the remaining editor can still be reviewed.
            fresh = call(owner, SWARM + "control", swarmId=swarm, action="run",
                         expectedPolicyRevision=policy["policyRevision"], idempotencyKey=str(uuid4()))
            fresh_scope = {"swarmId": swarm, "runId": fresh["runId"]}
            ready = routed(review_wire, review_route, SWARM + "inspect", **fresh_scope)
            fresh_attempt, = ready["dispatchableAttemptIds"]
            assert fresh_attempt != attempt
            started = routed(review_wire, review_route, SWARM + "node", **fresh_scope, nodeId="review",
                             attemptId=fresh_attempt, expectedRunRevision=fresh["revision"],
                             expectedPolicyRevision=policy["policyRevision"], idempotencyKey=str(uuid4()),
                             operation={"action": "dispatch"})
            assert started["accepted"] and started["attemptId"] == fresh_attempt, started
            fresh_id = "exprun_swarm_" + fresh_attempt
            deadline = time.monotonic() + 30
            while True:
                result = call(owner, EXP + "inspect", experimentId=experiment)
                if any(m["runId"] == fresh_id for m in result["metrics"]):
                    break
                assert time.monotonic() < deadline, result
                time.sleep(0.1)
            keep = dict(runId=fresh_id, reason="Accept the new measured result",
                        decision="keep", idempotencyKey=str(uuid4()))
            kept = call(owner, EXP + "decision", **keep)
            assert kept["applied"] and kept["decision"]["runId"] == fresh_id, kept
            again = call(owner, EXP + "decision", **keep)
            assert not again["applied"] and again["decision"] == kept["decision"], again
            resolved = call(owner, SWARM + "inspect", **fresh_scope)
            assert [(a["id"], a["status"]) for a in resolved["attempts"]] == [(fresh_attempt, "completed")], resolved
            print("PASS paired claim authority: receipt isolation, restart, regrant, revoke, discard and fresh Keep")
            return

        foreign_experiment = call(owner, EXP + "create", definition={
            **definition, "id": "exp_" + str(uuid4()), "workspaceId": other,
        })["experiment"]["id"]
        routed(outer, route, EXP + "inspect", experimentId=foreign_experiment, error="host_operation_failed")
        routed(outer, route, EXP + "control", experimentId=foreign_experiment, targetHostId=server_id,
               action="launch", error="host_operation_failed")
        routed(outer, route, EXP + "create", definition={**definition, "workspaceId": other},
               error="host_operation_failed")
        routed(outer, route, EXP + "create", definition={**definition, "evaluator": {
            **definition["evaluator"], "command": "python3 evaluator.py",
        }}, error="host_operation_failed")
        local = routed(outer, route, EXP + "create", definition=definition)["experiment"]
        assert local["ownerId"] == device and len(local["baselineCommit"]) == 40, local
        experiment_id = local["id"]
        request = str(uuid4())
        run = routed(outer, route, EXP + "control", experimentId=experiment_id,
                     targetHostId=server_id, action="launch", request_id=request)["run"]
        assert run["id"] == "exprun_" + request
        deadline = time.monotonic() + 10
        while True:
            snapshot = routed(outer, route, EXP + "inspect", experimentId=experiment_id)
            if snapshot["metrics"]:
                break
            assert time.monotonic() < deadline, snapshot
            time.sleep(0.1)
        assert len(snapshot["runs"]) == len(snapshot["attempts"]) == 1
        assert snapshot["metrics"][0]["value"] == "13", snapshot
        reviewed = routed(outer, route, EXP + "decision", runId=run["id"], decision="keep",
                          reason="Measured fixture bytes", idempotencyKey=str(uuid4()))
        assert reviewed["applied"] is True and reviewed["decision"]["actorId"] == device
        replay = routed(outer, route, EXP + "control", experimentId=experiment_id,
                        targetHostId=server_id, action="launch", request_id=request)["run"]
        assert replay["id"] == run["id"] and replay["status"] == "kept", replay
        next_run = routed(outer, route, EXP + "control", experimentId=experiment_id,
                          targetHostId=server_id, action="launch")["run"]
        snapshot = routed(outer, route, EXP + "inspect", experimentId=experiment_id)
        current = next(item for item in snapshot["runs"] if item["id"] == next_run["id"])
        for _ in range(20):
            if current["status"] == "paused":
                break
            time.sleep(0.1)
            snapshot = routed(outer, route, EXP + "inspect", experimentId=experiment_id)
            current = next(item for item in snapshot["runs"] if item["id"] == next_run["id"])
        stopped = routed(outer, route, EXP + "control", experimentId=experiment_id, targetHostId=server_id,
                         action="cancel", runId=current["id"], expectedRevision=current["revision"])["run"]
        assert stopped["status"] == "canceled", stopped
        routed(outer, route, EXP + "add_to_swarm", experimentId=experiment_id, swarmId="fixture",
               error="unsupported_capability")

        sweep = {"path": "README.md", "find": "paired", "replacements": ["test", "x"]}
        saved = routed(outer, route, EXP + "create", definition={
            **definition, "id": "exp_" + str(uuid4()), "sweep": sweep,
        })["experiment"]
        assert saved["sweep"] == sweep and saved["ownerId"] == device, saved
        trial_run = routed(outer, route, EXP + "control", experimentId=saved["id"],
                           targetHostId=server_id, action="launch")["run"]
        deadline = time.monotonic() + 10
        while True:
            trial = routed(outer, route, EXP + "inspect", experimentId=saved["id"])
            if trial["metrics"]:
                break
            assert time.monotonic() < deadline, trial
            time.sleep(0.1)
        result = trial["attempts"][0]["sweepResult"]
        assert result["sourceCommit"] == saved["baselineCommit"] and result["selected"] == 2, result
        assert [item["value"] for item in result["trials"]] == ["13", "11", "8"], result
        review = {"runId": trial_run["id"], "decision": "keep",
                  "reason": "Reviewed alternative two", "idempotencyKey": str(uuid4())}
        for invalid in [{}, {"sweepDigest": result["trials"][1]["digest"]}]:
            routed(outer, route, EXP + "decision", error="host_operation_failed", **review, **invalid)
        assert call(owner, EXP + "inspect", experimentId=saved["id"])["runs"][0]["status"] == "paused"
        review["sweepDigest"] = result["trials"][2]["digest"]
        kept = routed(outer, route, EXP + "decision", **review)
        assert kept["applied"] and kept["decision"]["actorId"] == device, kept
        replayed = routed(outer, route, EXP + "decision", **review)
        assert not replayed["applied"] and replayed["decision"] == kept["decision"], replayed
        assert (root / "authorized/README.md").read_bytes() == b"hello paired\n"

        survivor, _, survivor_record, survivor_owner = host("survivor", relayUrl="ws://" + relay_endpoint)
        survivor_id = survivor_record["serverId"]
        survivor_invite = cli(survivor, "host", "invite", "--interact")["invitation"]
        survivor_device = cli(manager, "host", "pair", "--name", "survivor fixture",
                              source=survivor_invite)["device_id"]
        # Use enough committed files to observe an active real Git measurement before the kill.
        count = 384
        loss_work = cli(target, "workspace", "create", git_checkout("loss-input", count=count, size=131))["id"]
        live_work = cli(survivor, "workspace", "create", git_checkout("live-input", count=count, size=179))["id"]
        loss_grant = membership(loss_work, device)
        membership(live_work, survivor_device, on=survivor_owner)
        loss_wire = owner_wire(manager, manager_record, "loss-launch")
        live_wire = owner_wire(manager, manager_record, "live-launch")
        watch_wire = owner_wire(manager, manager_record, "loss-watch")
        loss_route = connect(loss_wire, server_id, "loss", allowed=True)
        live_route = connect(live_wire, survivor_id, "live", allowed=True)
        watch_route = connect(watch_wire, server_id, "loss-watch", allowed=True)

        def prepare(wire, route, workspace, server):
            result = routed(wire, route, EXP + "create", definition={
                **definition, "id": "exp_" + str(uuid4()), "workspaceId": workspace,
                "targetHostId": server, "allowedPaths": ["inputs"],
            })["experiment"]
            return {"experimentId": result["id"], "targetHostId": server, "action": "launch"}

        def exercise_host_loss(owner):
            lost = prepare(loss_wire, loss_route, loss_work, server_id)
            live = prepare(live_wire, live_route, live_work, survivor_id)
            # Keep the lost launch reply unread and verify its admission independently.
            loss_key = send_routed(loss_wire, loss_route, EXP + "control", **lost)
            live_key = send_routed(live_wire, live_route, EXP + "control", **live)
            accepted = receive_routed(live_wire, live_route, EXP + "control", live_key)["run"]
            assert accepted["id"] == "exprun_" + live_key and accepted["status"] == "evaluating", accepted
            deadline = time.monotonic() + 5
            while True:
                ledger = call(owner, EXP + "inspect", experimentId=lost["experimentId"])
                if ledger["runs"]:
                    break
                assert time.monotonic() < deadline, ledger
                time.sleep(0.02)
            interrupted = ledger["runs"][0]
            assert interrupted["id"] == "exprun_" + loss_key and interrupted["status"] == "evaluating", ledger
            assert not ledger["metrics"] and len(ledger["attempts"]) == 1, ledger
            loss_wire.close()
            target_fixture.crash()
            closed(watch_wire, watch_route, "host_offline")
            open_error(live_wire, opening(live_wire, server_id, "still-offline"), "host_offline", timeout=12)

            def measured(wire, route, experiment, expected, run_id, attempt_count):
                deadline = time.monotonic() + 15
                while True:
                    ledger = routed(wire, route, EXP + "inspect", experimentId=experiment)
                    assert len(ledger["runs"]) == 1 and len(ledger["attempts"]) == attempt_count, ledger
                    run = ledger["runs"][0]
                    assert run["id"] == run_id and run["attemptCount"] == attempt_count, ledger
                    if ledger["metrics"]:
                        assert run["status"] == "paused", ledger
                        assert [metric["value"] for metric in ledger["metrics"]] == [str(expected)], ledger
                        measured = [attempt["id"] for attempt in ledger["attempts"] if attempt["status"] == "measured"]
                        assert [metric["attemptId"] for metric in ledger["metrics"]] == measured, ledger
                        return ledger
                    assert run["status"] == "evaluating" and time.monotonic() < deadline, ledger
                    time.sleep(0.05)

            measured(live_wire, live_route, live["experimentId"], count * 179, accepted["id"], 1)
            routed(live_wire, live_route, EXP + "control", request_id=loss_key,
                   error="host_operation_failed", **{**live, "targetHostId": server_id})
            record = target_fixture.start()
            assert record["serverId"] == server_id
            owner = owner_wire(target, record, "target-restored")
            outer = owner_wire(manager, manager_record, "manager-restored")
            route = connect(outer, server_id, "restored", allowed=True)
            crashed = routed(outer, route, EXP + "control", request_id=loss_key, **lost)["run"]
            assert crashed["id"] == interrupted["id"] and crashed["status"] == "crashed", crashed
            assert crashed["attemptCount"] == 1 and crashed["revision"] > interrupted["revision"], crashed
            ledger = routed(outer, route, EXP + "inspect", experimentId=lost["experimentId"])
            assert not ledger["metrics"] and not ledger["artifacts"] and len(ledger["attempts"]) == 1, ledger
            assert ledger["attempts"][0]["status"] == "crashed", ledger
            retry = {**lost, "action": "retry", "runId": crashed["id"], "expectedRevision": crashed["revision"]}
            routed(outer, route, EXP + "control", error="host_operation_failed",
                   **{**retry, "expectedRevision": interrupted["revision"]})
            assert routed(outer, route, EXP + "control", **retry)["run"]["attemptCount"] == 2
            recovered = measured(outer, route, lost["experimentId"], count * 131, crashed["id"], 2)
            assert {attempt["status"] for attempt in recovered["attempts"]} == {"crashed", "measured"}, recovered
            assert len(recovered["artifacts"]) == 1, recovered
            assert routed(outer, route, EXP + "control", request_id=loss_key, **lost)["run"]["attemptCount"] == 2
            print("PASS concurrent paired-host evaluation: survivor completed during SIGKILL outage; "
                  "original receipt recovered without evidence; fresh retry measured once", flush=True)
            return owner, outer, route

        if not swarm_only:
            owner, outer, route = exercise_host_loss(owner)

        # Bind an existing node via the same attach request the workspace UI uses.
        measure_id = call(owner, EXP + "create", definition={
            **definition, "id": "exp_" + str(uuid4()),
        })["experiment"]["id"]

        def create_swarm(node, *, workspace=work):
            return call(owner, SWARM + "create", definition={
                **graph, "id": "swarm_" + str(uuid4()), "workspaceId": workspace, "nodes": [node],
            })["swarm"]["id"]

        def allow_hosts(swarm_id, destinations):
            setup = call(owner, SWARM + "inspect", swarmId=swarm_id)
            return call(owner, SWARM + "policy.update", swarmId=swarm_id,
                        expectedPolicyRevision=setup["policyRevision"],
                        policy={**setup["policy"], "hostAllowlist": destinations})["policyRevision"]

        def queued_dispatch(swarm_id, node_id="review"):
            setup = call(owner, SWARM + "inspect", swarmId=swarm_id)
            destinations = [n["hostId"] for n in setup["swarm"]["nodes"] if "hostId" in n]
            policy = setup["policyRevision"]
            if destinations and setup["policy"]["hostAllowlist"] != destinations:
                policy = allow_hosts(swarm_id, destinations)
            launch = call(owner, SWARM + "control", swarmId=swarm_id, action="run", idempotencyKey=str(uuid4()),
                          expectedPolicyRevision=policy)
            scope = {"swarmId": swarm_id, "runId": launch["runId"]}
            queued = call(owner, SWARM + "inspect", **scope)
            attempt = next(a for a in queued["attempts"] if a["nodeId"] == node_id)
            assert attempt["status"] == "queued", queued
            return dict(**scope, nodeId=node_id, attemptId=attempt["id"],
                        expectedRunRevision=launch["revision"], expectedPolicyRevision=launch["policyRevision"],
                        idempotencyKey=str(uuid4()), operation={"action": "dispatch"}), scope

        node = {**graph["nodes"][0], "maxAttempts": 2}
        legacy_id = call(owner, EXP + "create", definition={
            **definition, "id": "exp_" + str(uuid4()),
        })["experiment"]["id"]
        legacy_graph = create_swarm(node)
        legacy_attachment = call(owner, EXP + "add_to_swarm", swarmId=legacy_graph, experimentId=legacy_id)
        legacy_dispatch, legacy_scope = queued_dispatch(legacy_graph, legacy_attachment["nodeId"])
        legacy = routed(outer, route, SWARM + "inspect", **legacy_scope)
        assert legacy["dispatchableAttemptIds"] == []
        legacy_node = next(n for n in legacy["swarm"]["nodes"] if n["id"] == legacy_attachment["nodeId"])
        assert "hostId" not in legacy_node, legacy_node
        assert call(owner, SWARM + "node", **legacy_dispatch)["accepted"]

        measure_graph = create_swarm(node)
        call(owner, EXP + "add_to_swarm", swarmId=measure_graph, experimentId=measure_id, nodeId="review")
        allow_hosts(measure_graph, [server_id])
        attached = call(owner, EXP + "add_to_swarm", swarmId=measure_graph,
                        experimentId=measure_id, nodeId="review")
        assert attached["nodeId"] == "review", attached
        fresh_graph = create_swarm(node)
        allow_hosts(fresh_graph, [server_id])
        fresh = call(owner, EXP + "add_to_swarm", swarmId=fresh_graph, experimentId=measure_id)
        fresh_snapshot = call(owner, SWARM + "inspect", swarmId=fresh_graph)
        assert next(n for n in fresh_snapshot["swarm"]["nodes"] if n["id"] == fresh["nodeId"])["hostId"] == server_id
        dispatch, scope = queued_dispatch(measure_graph)
        queued = routed(outer, route, SWARM + "inspect", **scope)
        assert queued["swarm"]["nodes"][0]["hostId"] == server_id, queued
        assert queued["retryableNodeIds"] == []
        assert queued["dispatchableAttemptIds"] == [dispatch["attemptId"]]
        observer_wire = owner_wire(observer, observer_record, "observe-dispatch")
        observer_route = connect(observer_wire, server_id, "observe-dispatch", allowed=False)
        routed(observer_wire, observer_route, SWARM + "node", error="unsupported_capability", **dispatch)
        routed(live_wire, live_route, SWARM + "node", error="host_operation_failed", **dispatch)
        denied = [
            create_swarm(node),
            create_swarm({**node, "kind": "experiment", "experimentId": measure_id, "hostId": survivor_id}),
            create_swarm({**node, "kind": "experiment", "experimentId": experiment_id, "hostId": server_id}),
            create_swarm({**node, "kind": "experiment", "experimentId": foreign_experiment,
                          "hostId": server_id}, workspace=other),
        ]
        request_id = str(uuid4())
        owner.send(EXP + "add_to_swarm.request", requestId=request_id, swarmId=denied[1],
                   experimentId=measure_id, nodeId="review")
        attachment_error = owner.receive("error", request_id, timeout=10)
        assert "must share a destination host" in attachment_error["error"], attachment_error
        for graph_id in denied:
            refused, refused_scope = queued_dispatch(graph_id)
            routed(outer, route, SWARM + "node", error="host_operation_failed", **refused)
            unchanged = call(owner, SWARM + "inspect", **refused_scope)
            assert unchanged["attempts"][0]["status"] == "queued", unchanged
        for invalid in [
            {"expectedRunRevision": dispatch["expectedRunRevision"] + 1},
            {"expectedPolicyRevision": dispatch["expectedPolicyRevision"] + 1},
            {"attemptId": str(uuid4())},
        ]:
            routed(outer, route, SWARM + "node", error="host_operation_failed", **{**dispatch, **invalid})
        assert not call(owner, EXP + "inspect", experimentId=measure_id)["runs"]
        ack_dispatch = routed(outer, route, SWARM + "node", **dispatch)
        assert ack_dispatch["accepted"] and ack_dispatch["attemptId"] == dispatch["attemptId"], ack_dispatch
        deadline = time.monotonic() + 20
        while True:
            ledger = call(owner, EXP + "inspect", experimentId=measure_id)
            if ledger["metrics"]:
                break
            assert time.monotonic() < deadline, ledger
            time.sleep(.1)
        assert ledger["metrics"][0]["value"] == str(len(b"hello paired\n")), ledger
        assert ledger["runs"][0]["id"] == "exprun_swarm_" + dispatch["attemptId"], ledger
        call(owner, EXP + "decision", runId=ledger["runs"][0]["id"], decision="discard",
             reason="Release the failed measurement for a bounded retry", idempotencyKey=str(uuid4()))
        while True:
            failed = routed(outer, route, SWARM + "inspect", **scope)
            if failed["retryableNodeIds"] == ["review"]:
                break
            assert time.monotonic() < deadline, failed
            time.sleep(.1)
        replay = routed(outer, route, SWARM + "node", **dispatch)
        assert replay["revision"] == ack_dispatch["revision"] and replay["attemptId"] == dispatch["attemptId"], replay
        routed(outer, route, SWARM + "node", error="host_operation_failed",
               **{**dispatch, "idempotencyKey": str(uuid4()), "expectedRunRevision": failed["runs"][0]["revision"]})
        assert len(failed["attempts"]) == 1 and failed["dispatchableAttemptIds"] == [], failed
        source_workspace = cli(manager, "workspace", "create", git_checkout("source"))["id"]
        assert not call(outer, SWARM + "list", workspaceId=source_workspace)["swarms"]
        assert not call(outer, EXP + "list", workspaceId=source_workspace)["experiments"]
        assert not call(survivor_owner, SWARM + "list", workspaceId=live_work)["swarms"]
        assert len(call(survivor_owner, EXP + "list", workspaceId=live_work)["experiments"]) == (0 if swarm_only else 1)
        print("PASS paired dispatch: destination-bound attachment, only destination executes, replay and refusal checks")
        retry_node = dict(**scope, nodeId="review", action="retry", expectedRunRevision=failed["runs"][0]["revision"],
                          expectedPolicyRevision=failed["policyRevision"], idempotencyKey=str(uuid4()))
        assert failed["attempts"][0]["status"] == "failed"
        routed(outer, route, SWARM + "control", error="unsupported_capability", **retry_node, prompt="extra")
        routed(outer, route, SWARM + "control", error="host_operation_failed",
               **{**retry_node, "expectedRunRevision": dispatch["expectedRunRevision"]})
        ack = routed(outer, route, SWARM + "control", **retry_node)
        assert ack["accepted"] and ack["revision"] > retry_node["expectedRunRevision"]
        replay_retry = routed(outer, route, SWARM + "control", **retry_node)
        assert replay_retry["revision"] == ack["revision"]
        refreshed = routed(outer, route, SWARM + "inspect", **scope)
        assert refreshed["retryableNodeIds"] == []
        assert sorted((a["attempt"], a["status"]) for a in refreshed["attempts"]) == [(1, "failed"), (2, "queued")]
        assert len(call(owner, EXP + "inspect", experimentId=measure_id)["runs"]) == 1
        print("PASS paired retry: one queued attempt, stale/replay/extra-field checks and no execution")

        call(owner, ROAM + "membership.revoke", workspaceId=loss_work, subjectId=device,
             expectedRevision=loss_grant["revision"])
        call(owner, ROAM + "membership.revoke", workspaceId=work, subjectId=device,
             expectedRevision=grant["revision"])
        routed(outer, route, SWARM + "control", error="host_operation_failed", **retry_node)
        routed(outer, route, SWARM + "node", error="host_operation_failed", **dispatch)
        routed(outer, route, EXP + "inspect", experimentId=experiment_id, error="host_operation_failed")
        routed(outer, route, SWARM + "inspect", **selected, error="host_operation_failed")
        routed(outer, route, SWARM + "control", action="emergencyStop", **command, error="host_operation_failed")
        routed(outer, route, EXP + "control", experimentId=experiment_id, targetHostId=server_id,
               action="launch", request_id=request, error="host_operation_failed")
        connect(outer, server_id, "after-membership-revocation", allowed=False)
        assert cli(target, "host", "revoke", device)["revoked"] is True
        revoked = outer.receive(CLOSED, timeout=10)
        assert revoked["code"] == "permission_denied", revoked
        final = call(owner, EXP + "inspect", experimentId=experiment_id)
        assert {run["status"] for run in final["runs"]} == {"kept", "canceled"}, final
        assert not call(owner, EXP + "inspect", experimentId=foreign_experiment)["runs"]
    print("PASS paired Swarm controls, stale/replay checks, sweep digest refusal, review, cancel and revocation")


def exercise_cross_host(call, source, destination, source_work, source_host, target_work, target_host,
                        device, grant, restart_source, crash_source, restart_target, crash_target,
                        baseline, source_checkout, target_checkout):
    def refuses(wire, kind, **fields):
        ident = str(uuid4())
        wire.send(kind + ".request", requestId=ident, **fields)
        expected = "rpc_error" if kind.startswith(SWARM) else "error"
        error = wire.receive(expected, ident, timeout=10)
        assert error.get("error") or error.get("message"), error

    def wait_for(read, ready, *, timeout=20):
        deadline = time.monotonic() + timeout
        while True:
            value = read()
            if ready(value):
                return value
            assert time.monotonic() < deadline, value
            time.sleep(0.12)

    def experiment(wire, workspace, host, path, title):
        plan = dict(
            id="exp_" + str(uuid4()), workspaceId=workspace, ownerId="local-owner",
            title=title, objective="Measure committed bytes", hypothesis="", baselineCommit=baseline(path),
            targetHostId=host, topology="local", allowedPaths=["README.md"],
            allowedCommands=["pilsner:source-bytes"], providerAllowlist=[],
            budget=dict(wallClockSeconds=45, providerBudgetCents=0, computeSeconds=45,
                        maxAttempts=1, maxArtifactBytes=65536),
            evaluator=dict(command="pilsner:source-bytes", metricName="bytes", direction="lowerIsBetter",
                           targetValue=None, tolerance=None, version="fixture-v1", protectedPaths=[]),
            createdAt="fixture", updatedAt="fixture",
        )
        saved = call(wire, EXP + "create", definition=plan)["experiment"]
        assert saved["baselineCommit"] == plan["baselineCommit"] and saved["targetHostId"] == host, saved
        return saved["id"]

    target_experiment = experiment(destination, target_work, target_host, target_checkout, "Destination measurement")
    local_experiment = experiment(source, source_work, source_host, source_checkout, "Source prerequisite")

    def placements():
        return call(source, SWARM + "measurements", workspaceId=source_work, serverId=target_host)

    choices = placements()
    assert (choices["workspaceId"], choices["serverId"]) == (source_work, target_host), choices
    selected, = choices["items"]
    assert selected["workspaceId"] == target_work and selected["experimentId"] == target_experiment, selected
    assert selected["baselineCommit"] == baseline(target_checkout), selected
    binding = selected["binding"]
    assert len(binding) == 64 and all(c in "0123456789abcdef" for c in binding), selected

    def node(name, **details):
        return {"id": name, "title": name, "kind": "analysis", "dependsOn": [], "topology": "local",
                "riskClass": "r0", "maxAttempts": 1, "requiredArtifacts": [], **details}

    paired = node("remote", kind="experiment", topology="pairedHosts", riskClass="r2", hostId=target_host,
                  experimentId=target_experiment, pairedMeasurement={
                      "workspaceId": target_work, "registrationId": choices["registrationId"], "binding": binding,
                  })

    def start(remote, *, predecessor=False, siblings=()):
        inputs = [remote, *siblings]
        nodes = [node("before", kind="experiment", experimentId=local_experiment,
                      hostId=source_host), {**remote, "dependsOn": ["before"]}] if predecessor else inputs
        graph = dict(id="swarm_" + str(uuid4()), workspaceId=source_work, ownerId="local-owner",
                     title="Two-host source measurements", autoApproveThrough=2, evaluatorRequired=False,
                     createdAt="fixture", updatedAt="fixture",
                     nodes=[*nodes, node("after", dependsOn=[item["id"] for item in inputs])])
        swarm = call(source, SWARM + "create", definition=graph)["swarm"]
        assert swarm["nodes"][-2]["pairedMeasurement"] == inputs[-1]["pairedMeasurement"], swarm
        initial = call(source, SWARM + "inspect", swarmId=swarm["id"])
        policy = {**initial["policy"], "hostAllowlist": [source_host, target_host]}
        update = call(source, SWARM + "policy.update", swarmId=swarm["id"], policy=policy,
                      expectedPolicyRevision=initial["policyRevision"])
        run = call(source, SWARM + "control", swarmId=swarm["id"], action="run",
                   expectedPolicyRevision=update["policyRevision"], idempotencyKey=str(uuid4()))
        return {"swarmId": swarm["id"], "runId": run["runId"]}

    def inspect(scope):
        return call(source, SWARM + "inspect", **scope)

    def attempts(snapshot):
        return {attempt["nodeId"]: attempt for attempt in snapshot["attempts"]}

    def command(snapshot, name):
        run = snapshot["runs"][0]
        return dict(swarmId=run["swarmId"], runId=run["id"], nodeId=name, attemptId=attempts(snapshot)[name]["id"],
                    expectedRunRevision=run["revision"], expectedPolicyRevision=snapshot["policyRevision"],
                    idempotencyKey=str(uuid4()), operation={"action": "dispatch"})

    def target_ledger():
        return call(destination, EXP + "inspect", experimentId=target_experiment)

    def review_from(wire, run_id, decision="keep"):
        return call(wire, EXP + "decision", runId=run_id, decision=decision,
                    reason="Review exact host measurement", idempotencyKey=str(uuid4()))

    scope = start(paired, predecessor=True)
    first = inspect(scope)
    assert set(attempts(first)) == {"before"}, first
    call(source, SWARM + "node", **command(first, "before"))
    local = wait_for(lambda: call(source, EXP + "inspect", experimentId=local_experiment),
                     lambda ledger: ledger["runs"] and ledger["runs"][0]["status"] == "paused")
    assert not target_ledger()["runs"] and set(attempts(inspect(scope))) == {"before"}
    assert review_from(source, local["runs"][0]["id"])["applied"]
    ready = wait_for(lambda: inspect(scope), lambda view: attempts(view).get("remote", {}).get("status") == "queued")
    launch = command(ready, "remote")
    assert ready["dispatchableAttemptIds"] == [launch["attemptId"]], ready
    refuses(source, SWARM + "node", **{**launch, "expectedRunRevision": launch["expectedRunRevision"] - 1})
    assert not target_ledger()["runs"]

    # Lose the source command reply and kill the daemon while the destination awaits Keep.
    source.send(SWARM + "node.request", requestId=str(uuid4()), **launch)
    source.close()
    measured = wait_for(target_ledger, lambda ledger: ledger["runs"] and ledger["runs"][0]["status"] == "paused")
    remote_run, = measured["runs"]
    metric, = measured["metrics"]
    assert metric["value"] == str(len(b"hello paired\n")) and remote_run["attemptCount"] == 1, measured
    crash_source()
    source = restart_source()
    replay = call(source, SWARM + "node", **launch)
    assert replay["accepted"] and replay["attemptId"] == launch["attemptId"], replay
    repeated = call(source, SWARM + "node", **launch)
    assert repeated["revision"] == replay["revision"] and repeated["attemptId"] == replay["attemptId"], repeated
    held = inspect(scope)
    assert attempts(held)["remote"]["status"] == "running" and "after" not in attempts(held), held
    review_state = wait_for(lambda: inspect(scope), lambda view: any(
        entry["stage"] == "review" for entry in view.get("pairedMeasurementStates", [])))
    assert review_state["pairedMeasurementStates"] == [{"stage": "review", "attemptId": launch["attemptId"]}]
    assert not held["artifacts"] and not held["evaluations"] and metric["id"] not in json.dumps(held), held
    refuses(source, EXP + "inspect", experimentId=target_experiment)
    refuses(source, EXP + "decision", runId=remote_run["id"], decision="keep",
            reason="Review from wrong host", idempotencyKey=str(uuid4()))
    assert [run["id"] for run in target_ledger()["runs"]] == [remote_run["id"]]
    assert review_from(destination, remote_run["id"])["applied"]
    joined = wait_for(lambda: inspect(scope), lambda view: "after" in attempts(view))
    assert attempts(joined)["remote"]["status"] == "completed" and attempts(joined)["after"]["status"] == "queued", joined
    assert joined["pairedMeasurementStates"] == [
        {"stage": "kept", "attemptId": launch["attemptId"], "bytes": len(b"hello paired\n")}]
    print("PASS cross-host Swarm: predecessor, one remote attempt, read-only source restart and destination Keep")

    for invalid in (
        {**paired, "hostId": source_host},
        {**paired, "pairedMeasurement": {**paired["pairedMeasurement"], "registrationId":
                                        choices["registrationId"][:-1] + ("b" if choices["registrationId"].endswith("a") else "a")}},
        {**paired, "pairedMeasurement": {**paired["pairedMeasurement"], "binding":
                                        ("b" if binding.startswith("a") else "a") + binding[1:]}},
    ):
        rejected_scope = start(invalid)
        view = inspect(rejected_scope)
        candidate = command(view, "remote")
        if candidate["attemptId"] not in view.get("dispatchableAttemptIds", []):
            refuses(source, SWARM + "node", **candidate)
        else:
            launched = call(source, SWARM + "node", **candidate)
            assert launched["accepted"], launched
            view = wait_for(lambda: inspect(rejected_scope),
                            lambda snapshot: attempts(snapshot)["remote"]["status"] == "failed")
        assert "after" not in attempts(view) and len(target_ledger()["runs"]) == 1, view

    def additional_run():
        keys = {run["id"] for run in target_ledger()["runs"]}
        scope = start(paired)
        accepted = call(source, SWARM + "node", **command(inspect(scope), "remote"))
        assert accepted["accepted"], accepted
        ledger = wait_for(target_ledger, lambda value: any(
            run["id"] not in keys and run["status"] == "paused" for run in value["runs"]))
        run, = [run for run in ledger["runs"] if run["id"] not in keys]
        return scope, run["id"]

    cancel_scope, cancel_run = additional_run()
    crash_target()
    live = wait_for(lambda: inspect(cancel_scope), lambda view: any(
        entry["stage"] == "unconfirmed" for entry in view.get("pairedMeasurementStates", [])))
    stopped = call(source, SWARM + "control", **cancel_scope, action="emergencyStop",
                   expectedRunRevision=live["runs"][0]["revision"], expectedPolicyRevision=live["policyRevision"],
                   idempotencyKey=str(uuid4()))
    assert stopped["status"] == "canceled", stopped
    crash_source()
    source = restart_source()
    pending_stop, = inspect(cancel_scope)["pairedMeasurementStates"]
    assert pending_stop["stage"] == "canceling", pending_stop
    destination = restart_target()
    wait_for(target_ledger, lambda ledger: any(run["id"] == cancel_run and run["status"] == "canceled"
                                              for run in ledger["runs"]))
    wait_for(lambda: inspect(cancel_scope), lambda view: any(
        entry["stage"] == "canceled" for entry in view.get("pairedMeasurementStates", [])))
    assert "after" not in attempts(inspect(cancel_scope))
    print("PASS cross-host Swarm: offline emergency stop survives source restart until destination confirms")

    # A disabled registration must stop the observer, even when its encrypted
    # link was already connected. A late Keep cannot release this workflow.
    disabled_scope, disabled_run = additional_run()
    wait_for(lambda: inspect(disabled_scope), lambda view: any(
        entry["stage"] == "review" for entry in view.get("pairedMeasurementStates", [])))
    def enable_registration(enabled):
        result = call(source, "hosts.update", registrationId=choices["registrationId"], patch={"enabled": enabled})
        assert result["host"]["enabled"] is enabled, result

    enable_registration(False)
    failed = wait_for(lambda: inspect(disabled_scope),
                      lambda view: attempts(view)["remote"]["status"] == "failed")
    assert failed["pairedMeasurementStates"][0]["stage"] == "failed"
    assert "after" not in attempts(failed)
    assert review_from(destination, disabled_run)["applied"]
    enable_registration(True)
    assert "after" not in attempts(inspect(disabled_scope))
    print("PASS cross-host Swarm: disabled registration stops observation and late Keep cannot release work")

    # Keep one destination ledger per node. No command is sent by this
    # observer after the restart; recovered claims must use status only.
    children = [experiment(destination, target_work, target_host, target_checkout, f"Parallel {i}")
                for i in range(16)]
    offers = {item["experimentId"]: item for item in placements()["items"]}
    parallel = [{**paired, "id": f"paired-{i}", "experimentId": eid,
                 "pairedMeasurement": {**paired["pairedMeasurement"], "binding": offers[eid]["binding"]}}
                for i, eid in enumerate(children)]
    batch = start(parallel[0], siblings=parallel[1:])
    for child in parallel:
        snapshot = inspect(batch)
        dispatch = command(snapshot, child["id"])
        assert dispatch["attemptId"] in snapshot["dispatchableAttemptIds"]
        assert call(source, SWARM + "node", **dispatch)["accepted"]

    def reviewing(snapshot):
        states = snapshot.get("pairedMeasurementStates", [])
        assert all("bytes" not in row for row in states)
        return len(states) == len(children) and all(row["stage"] == "review" for row in states)

    active = wait_for(lambda: inspect(batch), reviewing, timeout=40)
    assert active["runs"][0]["activeChildren"] == 16 and "after" not in attempts(active)
    crash_source()
    source = restart_source()
    for i, eid in enumerate(children):
        remote_state = call(destination, EXP + "inspect", experimentId=eid)
        only, = remote_state["runs"]
        assert only["status"] == "paused" and only["attemptCount"] == 1
        if i == 15:
            before_join = wait_for(lambda: inspect(batch), lambda view: sum(
                row["stage"] == "kept" for row in view["pairedMeasurementStates"]) == 15)
            assert "after" not in attempts(before_join)
        assert review_from(destination, only["id"])["applied"]
    complete = wait_for(lambda: inspect(batch), lambda view: "after" in attempts(view))
    assert attempts(complete)["after"]["status"] == "queued"
    assert len(complete["pairedMeasurementStates"]) == 16
    assert all(row["stage"] == "kept" and row["bytes"] == len(b"hello paired\n")
               for row in complete["pairedMeasurementStates"])
    for eid in children:
        only, = call(destination, EXP + "inspect", experimentId=eid)["runs"]
        assert only["status"] == "kept" and only["attemptCount"] == 1
    print("PASS cross-host Swarm: 16 concurrent claims, source restart, no replay and last-result join")

    revoked_scope, revoked_run = additional_run()
    call(destination, ROAM + "membership.revoke", workspaceId=target_work, subjectId=device,
         expectedRevision=grant["revision"])
    refuses(destination, EXP + "decision", runId=revoked_run, decision="keep", reason="Stale grant",
            idempotencyKey=str(uuid4()))
    assert "after" not in attempts(inspect(revoked_scope)), revoked_scope
    assert {run["status"] for run in target_ledger()["runs"] if run["id"] == revoked_run} != {"kept"}
    assert [row["id"] for row in call(source, EXP + "list", workspaceId=source_work)["experiments"]] == [local_experiment]
    print("PASS cross-host Swarm: wrong placement, cancellation, revocation and no source copy")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("--swarm-only", action="store_true", help="Skip the independent host-loss scenario")
    parser.add_argument("--grant-only", action="store_true", help="Exercise paired dispatch grant transitions")
    parser.add_argument("--run-creation-only", action="store_true", help="Exercise opted-in paired run creation")
    parser.add_argument("--draft-creation-only", action="store_true", help="Exercise reviewed paired draft creation")
    parser.add_argument("--cross-host", action="store_true", help="Exercise one exact paired measurement in a source DAG")
    parser.add_argument("--paired-agents", action="store_true", help="Exercise a destination-owned paired agent request")
    arguments = parser.parse_args()
    binary = arguments.binary.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="pilsner-paired-experiments-") as temporary:
        exercise(binary, Path(temporary), swarm_only=arguments.swarm_only, grant_only=arguments.grant_only,
                 run_creation_only=arguments.run_creation_only, draft_creation_only=arguments.draft_creation_only,
                 cross_host=arguments.cross_host, paired_agents=arguments.paired_agents)
    if not (arguments.swarm_only or arguments.grant_only or arguments.run_creation_only
            or arguments.draft_creation_only or arguments.cross_host or arguments.paired_agents):
        with tempfile.TemporaryDirectory(prefix="pilsner-paired-swarm-grants-") as temporary:
            exercise(binary, Path(temporary), grant_only=True)
        with tempfile.TemporaryDirectory(prefix="pilsner-paired-swarm-run-creation-") as temporary:
            exercise(binary, Path(temporary), run_creation_only=True)
