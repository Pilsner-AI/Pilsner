#!/usr/bin/env python3
"""Exercise exact Swarm parent decisions through real MCP and a synthetic provider."""
from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_delegation_journey import TOKEN, invoke, wait_for
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


def exercise(binary, root):
    home, repo = root / "home", root / "workspace"
    home.mkdir(mode=0o700)
    repo.mkdir()
    script = Path(__file__).with_name("mcp_delegation_journey.py").resolve()
    config = {
        "listen": "127.0.0.1:0",
        "tools": {"enabled": True},
        "providers": {
            "codex": {"command": sys.executable, "probe": False,
                      "args": ["-B", str(script), "--provider", str(root)],
                      "models": [{"id": "fixture"}]},
            **{name: {"disabled": True} for name in ("claude", "copilot", "opencode", "omp", "pi")},
        },
    }
    (home / "config.json").write_text(json.dumps(config))
    env = {"PATH": os.defpath, "HOME": str(home), "LANG": "C.UTF-8", "TMPDIR": str(root),
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}

    def cli(*args):
        return json.loads(subprocess.check_output(
            [binary, "--home", home, "--json", *args], env=env, cwd=repo, timeout=25,
        ))

    def rpc(method, **args):
        return cli("rpc", method, json.dumps(args))

    with ExitStack() as stack:
        endpoint = stack.enter_context(FixtureHost(binary, home, env)).start()
        token = (home / "runtime/local-credential").read_text().strip()
        wire = stack.enter_context(Wire(endpoint["listen"], token, str(uuid4())))
        workspace = cli("workspace", "create", repo)["id"]
        parent = rpc("agent.create", workspaceId=workspace, provider="codex", title="Review parent")["id"]
        sibling = rpc("agent.create", workspaceId=workspace, provider="codex", title="Sibling")["id"]
        child = rpc("mcp.agent.create", workspace=workspace, agent=parent, args={
            "provider": "codex/fixture", "title": "Review child", "notifyOnFinish": False,
            "initialPrompt": "Initialize the isolated child fixture.",
        })["agentId"]
        assert rpc("agent.get", id=child)["parentId"] == parent

        def swarm(method, **body):
            request = str(uuid4())
            wire.send("workspace.swarm." + method + ".request", requestId=request, **body)
            return wire.receive("workspace.swarm." + method + ".response", request, timeout=15)

        graph = "swarm_" + str(uuid4())
        node = {"id": "analysis", "title": "Analysis", "kind": "analysis", "riskClass": "r1",
                "maxAttempts": 1, "agentId": child, "provider": "codex", "reservedCents": 5,
                "prompt": "Fixture only; never send to an external provider."}
        swarm("create", definition={"id": graph, "ownerId": "ignored", "workspaceId": workspace,
              "title": "Fixture parent review", "nodes": [node], "autoApproveThrough": 0,
              "createdAt": "ignored", "updatedAt": "ignored"})
        assert "allowParentReview" not in swarm("inspect", swarmId=graph)["policy"]
        assert swarm("policy.update", swarmId=graph, expectedPolicyRevision=1, policy={
            "allowParentReview": True, "providerAllowlist": ["codex"], "hostAllowlist": [],
            "networkAllowed": False, "externalDestinations": [], "requireTwoPersonR3": True,
        })["policyRevision"] == 2
        swarm("control", swarmId=graph, expectedPolicyRevision=2, action="run")
        assert swarm("inspect", swarmId=graph)["attempts"][0]["status"] == "waiting_approval"

        rpc("agent.send", id=parent, prompt="capture swarm")
        capture = root / "swarm.private"
        server = wait_for(
            lambda: json.loads(capture.read_text()) if capture.exists() and capture.stat().st_size else None,
            "parent did not receive its launch proof",
        )
        assert TOKEN in server["env"]
        copied = {**server, "env": {**server["env"], "PILSNER_AGENT_ID": sibling}}
        assert invoke(copied, {}, name="list_swarm_parent_reviews")["isError"]
        reply = invoke(server, {}, name="list_swarm_parent_reviews")
        assert not reply["isError"], reply
        review, = reply["structuredContent"]["reviews"]
        assert review["childAgentId"] == child and review["reservedCents"] == 5
        decision = {"review": review, "approve": True, "reason": "Local fixture review"}
        stale = {**decision, "review": {**review, "runRevision": review["runRevision"] + 1}}
        assert invoke(server, stale, name="decide_swarm_parent_review")["isError"]
        assert swarm("inspect", swarmId=graph)["attempts"][0]["status"] == "waiting_approval"
        assert invoke(server, decision, name="decide_swarm_parent_review")["structuredContent"] == {"success": True}
        assert invoke(server, {**decision, "approve": False}, name="decide_swarm_parent_review")["isError"]
        seen = swarm("inspect", swarmId=graph)
        assert seen["attempts"][0]["status"] == "queued"
        assert seen["approvals"][0]["actorId"] == parent
        (root / "release-swarm").touch()
        wait_for(lambda: rpc("agent.get", id=parent)["status"] == "idle", "parent did not finish")
        assert invoke(server, {}, name="list_swarm_parent_reviews")["isError"]
        print("PASS: exact same-workspace Swarm parent review, stale and replay refusal, and expired launch proof")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-swarm-parent-") as temp:
        exercise(Path(sys.argv[1]).resolve(), Path(temp))
