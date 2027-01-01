#!/usr/bin/env python3
"""Verify mixed-model Swarm reviewer evidence over the real local wire."""
from contextlib import ExitStack, closing
import json
import os
from pathlib import Path
import secrets
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from daemon_password_journey import PasswordWire
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


CODEX_PROGRESS = "I will check the library guide."
CODEX_FINAL = "The library guide includes a contents page.\n\nIt ends with a glossary. "
CODEX_COMPLETE_PROMPT = "Check the library guide with a complete reply."
CODEX_INCOMPLETE_PROMPT = "Check the library guide with an incomplete reply."


def codex_fixture():
    assert sys.argv[1:] == ["--codex-fixture", "app-server"]
    thread = "fixture-" + uuid4().hex

    def emit(**frame):
        print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)

    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        if method == "initialized":
            continue
        if method == "initialize":
            emit(id=request["id"], result={"userAgent": "codex/0.172.0"})
        elif method in ("thread/start", "thread/resume"):
            params = request["params"]
            if method == "thread/resume":
                thread = params["threadId"]
            if params.get("sandbox") == "read-only":
                assert params["approvalPolicy"] == "never" and params["config"]["web_search"] == "disabled"
            emit(id=request["id"], result={"thread": {"id": thread}})
        elif method == "turn/start":
            assert request["params"]["threadId"] == thread
            prompt = "".join(block["text"] for block in request["params"]["input"]
                             if block["type"] == "text")
            if "Pinned library review" in prompt:
                if (Path.cwd().parent / "hold-started").exists():
                    (Path.cwd().parent / "unexpected-review").touch()
                assert params["sandbox"] == "read-only"
                assert request["params"]["sandboxPolicy"] == {"type": "readOnly"}
                assert request["params"]["approvalPolicy"] == "never"
                assert request["params"]["model"] in ("fixture-a", "fixture-b")
            complete = CODEX_COMPLETE_PROMPT in prompt
            assert complete or CODEX_INCOMPLETE_PROMPT in prompt, prompt
            turn = "fixture-turn-" + uuid4().hex

            def notify(name, **params):
                emit(method=name, params={"threadId": thread, **params})

            def item(name, **item):
                notify("item/" + name, turnId=turn, item=item)

            def delta(item_id, text):
                notify("item/agentMessage/delta", turnId=turn, itemId=item_id, delta=text)

            emit(id=request["id"], result={"turn": {"id": turn}})
            notify("turn/started", turn={"id": turn, "status": "inProgress"})
            if "Hold library turn" in prompt:
                gate = Path.cwd().parent
                (gate / "hold-started").touch()
                deadline = time.monotonic() + 20
                while not (gate / "release-turn").exists():
                    assert time.monotonic() < deadline
                    time.sleep(.05)
            item("started", id="progress", type="agentMessage", phase="commentary", text="")
            delta("progress", CODEX_PROGRESS)
            item("completed", id="progress", type="agentMessage", phase="commentary", text=CODEX_PROGRESS)
            item("started", id="plan", type="plan", text="")
            item("completed", id="plan", type="plan", text="Read the synthetic guide.")
            item("started", id="answer", type="agentMessage", phase="final_answer", text="")
            delta("answer", CODEX_FINAL[:18])
            if complete:
                delta("answer", CODEX_FINAL[18:])
                item("completed", id="answer", type="agentMessage", phase="final_answer", text=CODEX_FINAL)
            notify("turn/completed", turn={"id": turn, "status": "completed"})
        else:
            raise AssertionError(method)


def exercise(binary, root):
    home, repo = root / "host", root / "workspace"
    home.mkdir(mode=0o700)
    repo.mkdir(mode=0o700)
    env = {"PATH": os.defpath, "HOME": str(home), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
    password = secrets.token_urlsafe(32)
    password_file = home / "test-password"
    password_file.write_text(password + "\n")
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(password_file),
        "providers": {
            **{key: {"disabled": True, "probe": False} for key in
               ("claude", "copilot", "opencode", "omp", "pi")},
            "codex": {"command": sys.executable, "probe": False,
                      "args": ["-B", str(Path(__file__).resolve()), "--codex-fixture"],
                      "models": [{"id": "fixture-codex"}, {"id": "fixture-a", "aliases": ["old-a"]},
                                 {"id": "fixture-b"}]},
            "mock": {"adapter": "mock", "probe": False, "defaultModel": "fixture-alpha",
                     "models": [{"id": "fixture-alpha"}, {"id": "fixture-beta"}]},
        },
    }))
    (repo / "README.md").write_text("Offline library fixture\n")
    for cmd in [("init", "-q"), ("add", "."), ("-c", "user.name=Fixture", "-c",
                "user.email=fixture@example.invalid", "commit", "-qm", "fixture")]:
        subprocess.run(["git", *cmd], cwd=repo, env=env, timeout=15, check=True)

    def cli(*args):
        return json.loads(subprocess.check_output([binary, "--json", "--home", home, *args],
                                                cwd=repo, env=env, timeout=20))

    def agent(model, answer):
        return cli("rpc", "agent.create", json.dumps({
            "workspaceId": workspace, "provider": "mock", "model": model, "title": model,
            "featureValues": {"mockAssistantResponse": answer},
        }))["id"]

    def call(wire, method, *, refusal=False, **fields):
        req = str(uuid4())
        prefix = "workspace.swarm."
        wire.send(prefix + method + ".request", requestId=req, **fields)
        kind = "rpc_error" if refusal else prefix + method + ".response"
        return wire.receive(kind, req, timeout=15)

    def wait_for(read, predicate):
        deadline = time.monotonic() + 25
        while time.monotonic() < deadline:
            value = read()
            if predicate(value):
                return value
            time.sleep(.1)
        raise AssertionError("Timed out waiting for terminal Swarm state")

    def attempts(view):
        return {item["nodeId"]: item for item in view["attempts"]}

    def without_report(attempt):
        return "reviewer" not in attempt and "reviewerEvidence" not in attempt

    with ExitStack() as stack:
        host = stack.enter_context(FixtureHost(binary, home, env))
        endpoint = host.start()["listen"]
        token = (home / "runtime/local-credential").read_text().strip()

        def owner():
            return stack.enter_context(Wire(endpoint, token, str(uuid4())))

        wire = owner()
        workspace = cli("workspace", "create", repo)["id"]
        alpha_text = "The library guide includes a contents page."
        beta_text = "The library guide has no index."
        analysis_text = "This is an analysis, not a reviewer report."
        a = agent("fixture-alpha", alpha_text)
        b = agent("fixture-beta", beta_text)
        analysis = agent("fixture-alpha", analysis_text)
        swarm = "swarm_" + str(uuid4())

        def node(key, agent_id, *, kind="review", required=(), provider="mock",
                 prompt="Summarize the synthetic library guide."):
            return {"id": key, "title": key, "kind": kind, "topology": "local", "riskClass": "r0",
                    "maxAttempts": 1, "agentId": agent_id, "provider": provider, "dependsOn": [],
                    "reservedCents": 1 if provider == "codex" else 0,
                    "prompt": prompt, "requiredArtifacts": list(required)}

        codex_agents = {
            key: cli("rpc", "agent.create", json.dumps({
                "workspaceId": workspace, "provider": "codex", "model": "fixture-codex", "title": key,
            }))["id"] for key in ("codex-complete", "codex-incomplete")
        }

        call(wire, "create", definition={
            "id": swarm, "ownerId": "unused", "workspaceId": workspace, "title": "Library review",
            "autoApproveThrough": 2, "evaluatorRequired": False,
            "budget": {"wallClockSeconds": 90, "providerBudgetCents": 2,
                       "maxParallel": 1, "maxChildren": 5, "maxDepth": 5},
            "createdAt": "unused", "updatedAt": "unused",
            "nodes": [node("alpha", a, required=("summary",)), node("beta", b),
                      node("analysis", analysis, kind="analysis"),
                      node("codex-complete", codex_agents["codex-complete"],
                           provider="codex", prompt=CODEX_COMPLETE_PROMPT),
                      node("codex-incomplete", codex_agents["codex-incomplete"],
                           provider="codex", prompt=CODEX_INCOMPLETE_PROMPT)],
        })
        policy = {"providerAllowlist": ["mock", "codex"], "hostAllowlist": [], "networkAllowed": False,
                  "externalDestinations": [], "requireTwoPersonR3": True}
        assert call(wire, "policy.update", swarmId=swarm, policy=policy,
                    expectedPolicyRevision=1)["policyRevision"] == 2
        launched = call(wire, "control", action="run", swarmId=swarm, idempotencyKey=str(uuid4()),
                        expectedPolicyRevision=2)
        run_id = launched["runId"]

        def inspect(peer=wire):
            return call(peer, "inspect", swarmId=swarm, runId=run_id)

        def perform(snap, key, operation):
            record = attempts(snap)[key]
            run, = [row for row in snap["runs"] if row["id"] == run_id]
            return call(wire, "node", swarmId=swarm, runId=run_id, nodeId=key, attemptId=record["id"],
                        expectedRunRevision=run["revision"], expectedPolicyRevision=snap["policyRevision"],
                        idempotencyKey=str(uuid4()), operation=operation)

        before = inspect()
        assert all(without_report(row) for row in before["attempts"])
        perform(before, "alpha", {"action": "dispatch"})
        open_result = wait_for(inspect, lambda v: attempts(v)["alpha"]["status"] == "waiting_evidence")
        assert without_report(attempts(open_result)["alpha"])
        operator_note = "Operator evidence is not the model report."
        perform(open_result, "alpha", {"action": "submitArtifact", "kind": "summary", "title": "Operator note",
                                      "content": operator_note})
        for key in ("beta", "analysis", *codex_agents):
            snapshot = wait_for(inspect, lambda v: attempts(v).get(key, {}).get("status") == "queued")
            perform(snapshot, key, {"action": "dispatch"})
            wait_for(inspect, lambda v: attempts(v)[key]["status"] == "completed")
        completed = inspect()
        records = attempts(completed)
        for key, aid, model, answer in [
            ("alpha", a, "fixture-alpha", alpha_text), ("beta", b, "fixture-beta", beta_text),
        ]:
            row = records[key]
            assert row["status"] == "completed"
            assert row.get("reviewer") == {"agentId": aid, "provider": "mock", "model": model}, row
            assert row.get("reviewerEvidence") == answer, row
        assert without_report(records["analysis"])
        note, = completed["artifacts"]
        assert note["attemptId"] == records["alpha"]["id"] and note["content"] == operator_note
        assert note["content"] != records["alpha"]["reviewerEvidence"]
        print("PASS owner wire: completed local reviews bind distinct configured models and exact answers;",
              "queued, waiting-evidence and completed non-review attempts omit attribution")

        complete = records["codex-complete"]
        assert complete.get("reviewer") == {"agentId": codex_agents["codex-complete"],
                                           "provider": "codex", "model": "fixture-codex"}, complete
        assert complete.get("reviewerEvidence") == CODEX_FINAL, complete
        incomplete = records["codex-incomplete"]
        assert incomplete["status"] == "completed" and without_report(incomplete), incomplete
        print("PASS Codex app-server wire: progress and final messages stay separate;",
              "a partial final message yields no reviewer report despite turn completion")

        with PasswordWire(endpoint, password, protocol=True) as guest:
            denied = call(guest, "inspect", refusal=True, swarmId=swarm, runId=run_id)
            assert "collaboration requires an authenticated subject" in denied.get("error", ""), denied
            assert alpha_text not in json.dumps(denied) and beta_text not in json.dumps(denied)
            print("PASS authenticated nonowner cannot read reviewer evidence")

        assert attempts(inspect(owner())) == records
        assert "run does not belong" in call(wire, "inspect", refusal=True, swarmId=swarm,
                                            runId="unrelated-fixture-run").get("error", "")
        print("PASS reconnected owner sees the same attempt provenance; an unrelated run is refused")

        assert wire.server_info["swarmReviewLock"] == 1
        options = {"sandbox_mode": "read-only", "approval_policy": "never", "web_search": "disabled"}

        def agent_rpc(kind, **fields):
            req = str(uuid4())
            wire.send(kind + "request", requestId=req, **fields)
            result = wire.receive(kind + "response", req, timeout=12)
            assert not result.get("error"), result.get("error")
            return result

        pins = []
        for configured, canonical in [("old-a", "fixture-a"), ("fixture-b", "fixture-b")]:
            created = agent_rpc("agent.create.", workspaceId=workspace, idempotencyKey=str(uuid4()), config={
                "provider": "codex", "cwd": str(repo), "model": configured, "providerOptions": options,
            })["agent"]
            pins.append({"agentId": created["id"], "provider": "codex", "model": canonical})
        swarm = "swarm_review_" + str(uuid4())
        plan = {"id": swarm, "workspaceId": workspace, "ownerId": "local-owner",
                "title": "Pinned review", "createdAt": "now", "updatedAt": "now", "autoApproveThrough": 1,
                "nodes": [node(f"review-{i}", pin["agentId"], provider="codex",
                               prompt="Pinned library review. " + CODEX_COMPLETE_PROMPT)
                          for i, pin in enumerate(pins)]}
        assert "pinned" in call(wire, "create", refusal=True, definition=plan)["error"]
        plan["readOnlyReview"] = [pins[0], {**pins[1], "model": "fixture-a"}]
        assert "distinct" in call(wire, "create", refusal=True, definition=plan)["error"]
        plan["readOnlyReview"] = [{**pins[0], "model": "old-a"}, pins[1]]
        assert "model changed" in call(wire, "create", refusal=True, definition=plan)["error"]
        unbound = codex_agents["codex-complete"]
        unrestricted = {**plan, "readOnlyReview": [pins[0], {**pins[1], "agentId": unbound,
                                                            "model": "fixture-codex"}],
                        "nodes": [plan["nodes"][0], {**plan["nodes"][1], "agentId": unbound}]}
        assert "read-only settings" in call(wire, "create", refusal=True, definition=unrestricted)["error"]
        plan["readOnlyReview"] = pins
        assert call(wire, "create", definition=plan)["swarm"]["readOnlyReview"] == pins
        call(wire, "policy.update", swarmId=swarm, expectedPolicyRevision=1,
             policy={**policy, "networkAllowed": True})
        assert "network" in call(wire, "control", refusal=True, action="run", swarmId=swarm,
                                 idempotencyKey=str(uuid4()), expectedPolicyRevision=2)["error"]
        call(wire, "policy.update", swarmId=swarm, expectedPolicyRevision=2, policy=policy)

        def change(model):
            assert agent_rpc("set_agent_model_", agentId=pins[1]["agentId"], modelId=model,
                             expectedProvider="codex")["accepted"]

        def start_review(refusal=False):
            return call(wire, "control", refusal=refusal, action="run", swarmId=swarm,
                        idempotencyKey=str(uuid4()), expectedPolicyRevision=3)

        change("fixture-a")
        assert "model changed" in start_review(True)["error"]
        change("fixture-b")
        run_id = start_review()["runId"]
        view = inspect(wire)
        assert not view.get("canReassign")
        step = attempts(view)["review-0"]
        scope = dict(swarmId=swarm, runId=run_id, nodeId=step["nodeId"], expectedPolicyRevision=3,
                     expectedRunRevision=view["runs"][0]["revision"])
        assert "assignments are fixed" in call(wire, "node", refusal=True, **scope, attemptId=step["id"],
            idempotencyKey=str(uuid4()), operation={"action": "reassign", "agentId": pins[1]["agentId"],
                                                   "reason": "Replacement reviewer"})["error"]
        assert "instead of retrying" in call(wire, "control", refusal=True, **scope, action="retry",
                                             idempotencyKey=str(uuid4()))["error"]
        change("fixture-a")
        assert "model changed" in call(wire, "node", refusal=True, **scope, attemptId=step["id"],
            idempotencyKey=str(uuid4()), operation={"action": "dispatch"})["error"]
        assert all(a["status"] == "queued" for a in inspect(wire)["attempts"])
        change("fixture-b")
        wire.close()
        endpoint = host.restart()["listen"]
        token = (home / "runtime/local-credential").read_text().strip()
        wire = owner()
        assert inspect(wire)["swarm"]["readOnlyReview"] == pins
        for i, pin in enumerate(pins):
            key = f"review-{i}"
            perform(inspect(wire), key, {"action": "dispatch"})
            finished = wait_for(lambda: inspect(wire), lambda v: attempts(v)[key]["status"] == "completed")
            assert attempts(finished)[key]["reviewer"] == pin
        print("PASS host-pinned review models, alias resolution, read-only launch, stale refusals and restart")

        # Queue a normal model switch before the already authorized review. By the
        # time the worker claims the review it must withdraw it without a turn.
        run_id = start_review()["runId"]
        reviewer = pins[0]["agentId"]
        sent = str(uuid4())
        wire.send("pilsner.request", action="agent.send.scoped", requestId=sent, idempotencyKey=sent,
                  args={"args": {"id": reviewer, "prompt": "Hold library turn. " + CODEX_COMPLETE_PROMPT,
                                  "activeTurnBehavior": "queue"}})
        assert wire.receive("pilsner.response", sent, timeout=12)["result"]["messageId"]
        wait_for(lambda: (root / "hold-started").exists(), bool)
        switched = agent_rpc("agent.provider.switch.", agentId=reviewer, messageId=str(uuid4()),
                             provider="codex", model="fixture-b", providerOptions=options,
                             activeTurnBehavior="queue", text=CODEX_COMPLETE_PROMPT)
        assert switched["accepted"]

        def review_outcomes():
            with closing(sqlite3.connect((home / "data/pilsner.db").as_uri() + "?mode=ro", uri=True)) as db:
                return dict(db.execute("SELECT message_id, state FROM send_outcomes WHERE agent_id=?", (reviewer,)))

        try:
            perform(inspect(wire), "review-0", {"action": "dispatch"})
            queued = wait_for(review_outcomes, lambda rows: "queued" in
                              [v for k, v in rows.items() if k.startswith("msg_swarm_")])
            message, = [k for k, v in queued.items() if k.startswith("msg_swarm_") and v == "queued"]
        finally:
            (root / "release-turn").touch()
        wait_for(review_outcomes, lambda rows: rows.get(message) == "withdrawn")
        assert agent_rpc("fetch_agent_", agentId=reviewer)["agent"]["model"] == "fixture-b"
        assert not (root / "unexpected-review").exists()
        print("PASS a queued switch changed the model; no stale reviewer turn reached the adapter")


if __name__ == "__main__" and sys.argv[1:] == ["--codex-fixture", "app-server"]:
    codex_fixture()
elif __name__ == "__main__":
    assert os.environ.get("PILSNER_OFFLINE") == "1"
    assert {name for _, name in socket.if_nameindex()} == {"lo"}
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-reviewer-wire-") as temp:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(temp))
