"""Exercise owner-offered agent work through a real encrypted Interact link."""
import json
import sqlite3
import time
from contextlib import closing
from uuid import uuid4


def exercise_agents(call, source, destination, source_work, source_host, target_work, target_host,
                    agent, grant, restart_source, crash_source, target, manager, paired_read):
    swarm = "workspace.swarm."

    def until(read, ready):
        end = time.monotonic() + 25
        while True:
            view = read()
            if ready(view):
                return view
            assert time.monotonic() < end, view
            time.sleep(.12)

    def inspect(wire, graph):
        return call(wire, swarm + "inspect", swarmId=graph)

    def create(wire, workspace, title, nodes):
        definition = dict(id="swarm_" + str(uuid4()), title=title, workspaceId=workspace,
                          ownerId="local-owner", autoApproveThrough=2, nodes=nodes,
                          evaluatorRequired=False, createdAt="fixture", updatedAt="fixture")
        return call(wire, swarm + "create", definition=definition)["swarm"]["id"]

    def configure(wire, graph, **changes):
        view = inspect(wire, graph)
        return call(wire, swarm + "policy.update", swarmId=graph,
                    expectedPolicyRevision=view["policyRevision"], policy={**view["policy"], **changes})

    def catalog():
        return call(source, swarm + "agents", workspaceId=source_work, serverId=target_host)

    def command(view):
        run = view["runs"][0]
        item = next(a for a in view["attempts"] if a["status"] == "queued")
        return dict(swarmId=run["swarmId"], runId=run["id"], nodeId=item["nodeId"], attemptId=item["id"],
                    idempotencyKey=str(uuid4()), expectedPolicyRevision=view["policyRevision"],
                    expectedRunRevision=run["revision"], operation={"action": "dispatch"})

    def messages(home):
        with closing(sqlite3.connect(home / "data/pilsner.db")) as db:
            return db.execute("SELECT COUNT(*) FROM operations WHERE kind='swarm_message'").fetchone()[0]

    prompt = "Fixture owner: review these local release notes without making changes."
    local = dict(id="review", title="Review release", kind="review", topology="local", agentId=agent,
                 provider="mock", riskClass="r2", maxAttempts=1, reservedCents=12, prompt=prompt)
    offered = create(destination, target_work, "Destination review", [local])
    assert catalog()["items"] == []
    assert inspect(destination, offered)["canOfferPairedAgent"]
    configure(destination, offered, hostAllowlist=[target_host], providerAllowlist=["mock"],
              allowPairedAgentRequests=True)
    directory = catalog()
    item, = directory["items"]
    assert (item["workspaceId"], item["swarmId"], item["agentId"]) == (target_work, offered, agent)
    assert len(item["binding"]) == 64 and item["reservedCents"] == 12
    assert set(item) == {"workspaceId", "swarmId", "agentId", "title", "kind", "riskClass",
                         "binding", "provider", "reservedCents"}
    assert prompt not in json.dumps(directory)

    # Generic paired Swarm readers see steps and approval metadata, not
    # instructions stored in the definition or frozen approval scope.
    private = create(destination, target_work, "Check scope", [{**local, "riskClass": "r3"}])
    policy = configure(destination, private, providerAllowlist=["mock"])
    call(destination, swarm + "control", swarmId=private, action="run",
         expectedPolicyRevision=policy["policyRevision"], idempotencyKey=str(uuid4()))
    owner_scope = inspect(destination, private)["approvals"][0]["requestedScope"]
    assert json.loads(owner_scope)["prompt"] == prompt
    listed = paired_read("list", workspaceId=target_work)
    assert {private, offered} <= {row["id"] for row in listed["swarms"]}
    assert prompt not in json.dumps(listed)
    detail = paired_read("inspect", swarmId=private)
    scope = json.loads(detail["approvals"][0]["requestedScope"])
    assert scope["nodeId"] == local["id"] and scope["reservedCents"] == 12
    assert "prompt" not in scope and prompt not in json.dumps(detail)
    print("PASS paired Swarm list, frozen run and approval preview keep instructions on the owner host")

    def start(cents=12):
        remote = dict(id="remote", title=item["title"], kind="review", topology="pairedHosts",
                      hostId=target_host, agentId=agent, provider="mock", riskClass="r2",
                      maxAttempts=1, reservedCents=cents, pairedAgent={
                          "workspaceId": target_work, "swarmId": offered, "binding": item["binding"],
                          "registrationId": directory["registrationId"],
                      })
        next_step = dict(id="join", title="Review result", dependsOn=["remote"], kind="review",
                         riskClass="r0", maxAttempts=1)
        graph = create(source, source_work, "Source workflow", [remote, next_step])
        settings = configure(source, graph, hostAllowlist=[source_host, target_host], providerAllowlist=["mock"])
        call(source, swarm + "control", swarmId=graph, action="run",
             expectedPolicyRevision=settings["policyRevision"], idempotencyKey=str(uuid4()))
        view = inspect(source, graph)
        cmd = command(view)
        assert view["dispatchableAttemptIds"] == [cmd["attemptId"]], view
        assert call(source, swarm + "node", **cmd)["accepted"]
        return graph, cmd

    bad, _ = start(cents=1)
    rejected = until(lambda: inspect(source, bad), lambda view: view["runs"][0]["status"] == "failed")
    assert not inspect(destination, offered)["runs"] and messages(target) == 0
    assert rejected["runs"][0]["spentCents"] == 0
    assert rejected["pairedAgentStates"][0]["stage"] == "failed"
    graph, cmd = start()

    def wait_review(graph):
        return until(lambda: inspect(source, graph),
                     lambda view: any(step["stage"] == "review" for step in view.get("pairedAgentStates", [])))

    wait_review(graph)
    incoming = inspect(destination, offered)
    assert len(incoming["runs"]) == 1 and messages(target) == 0
    assert incoming["incomingPairedAgent"] == {
        "sourceHostId": source_host, "deviceId": grant["subjectId"], "canDispatch": True,
    }
    assert incoming["swarm"]["nodes"][0]["prompt"] == prompt
    crash_source()
    source = restart_source()
    assert call(source, swarm + "node", **cmd)["attemptId"] == cmd["attemptId"]
    assert len(inspect(destination, offered)["runs"]) == 1
    assert messages(target) == 0
    assert call(destination, swarm + "node", **command(incoming))["accepted"]
    joined = until(lambda: inspect(source, graph),
                   lambda view: any(a["nodeId"] == "join" for a in view["attempts"]))
    assert joined["pairedAgentStates"] == [{"attemptId": cmd["attemptId"], "stage": "completed"}], joined
    assert not joined["artifacts"] and not joined["evaluations"] and prompt not in json.dumps(joined)
    assert messages(target) == 1 and messages(manager) == 0
    assert 0 <= joined["runs"][0]["spentCents"] <= 12
    assert "incomingPairedAgent" not in inspect(destination, offered)
    print("PASS paired agent: opt-in, reserved cost, owner dispatch, exact restart recovery and one destination turn")

    graph, _ = start()
    pending = wait_review(graph)
    run = pending["runs"][0]
    call(source, swarm + "control", swarmId=graph, runId=run["id"], action="emergencyStop",
         expectedRunRevision=run["revision"], expectedPolicyRevision=pending["policyRevision"],
         idempotencyKey=str(uuid4()))
    stopped = until(lambda: inspect(source, graph),
                    lambda view: view["pairedAgentStates"][0]["stage"] == "canceled")
    assert stopped["runs"][0]["status"] == "canceled"
    assert inspect(destination, offered)["runs"][0]["status"] == "canceled"
    assert messages(target) == 1

    graph, _ = start()
    wait_review(graph)
    held = inspect(destination, offered)
    assert held["incomingPairedAgent"]["canDispatch"]
    call(destination, "workspace.collaboration.membership.revoke", workspaceId=target_work,
         subjectId=grant["subjectId"], expectedRevision=grant["revision"])
    assert not inspect(destination, offered)["incomingPairedAgent"]["canDispatch"]
    rid = str(uuid4())
    destination.send(swarm + "node.request", requestId=rid, **command(held))
    assert destination.receive("rpc_error", rid, timeout=10)["code"] == "swarm_request_refused"
    failed = until(lambda: inspect(source, graph), lambda view: view["runs"][0]["status"] == "failed")
    assert failed["runs"][0]["spentCents"] == 12
    assert failed["pairedAgentStates"][0]["stage"] == "unconfirmed"
    assert all(a["nodeId"] != "join" for a in failed["attempts"])
    assert messages(target) == 1 and messages(manager) == 0
    assert catalog()["items"] == []
    print("PASS paired agent: emergency stop, revoked pending confirmation, no additional sends or dependency release")
