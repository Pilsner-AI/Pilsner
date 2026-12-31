#!/usr/bin/env python3
"""Verify mixed-model Swarm reviewer evidence over the real local wire."""
from contextlib import ExitStack
import json
import os
from pathlib import Path
import secrets
import socket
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
        elif method == "thread/start":
            emit(id=request["id"], result={"thread": {"id": thread}})
        elif method == "turn/start":
            assert request["params"]["threadId"] == thread
            prompt = "".join(block["text"] for block in request["params"]["input"]
                             if block["type"] == "text")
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
                      "models": [{"id": "fixture-codex"}]},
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


if __name__ == "__main__" and sys.argv[1:] == ["--codex-fixture", "app-server"]:
    codex_fixture()
elif __name__ == "__main__":
    assert os.environ.get("PILSNER_OFFLINE") == "1"
    assert {name for _, name in socket.if_nameindex()} == {"lo"}
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-reviewer-wire-") as temp:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(temp))
