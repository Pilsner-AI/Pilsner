#!/usr/bin/env python3
"""Exercise safe agent inspection and the legacy raw record using a local fixture."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost

PRIVATE = "fixture-private-provider-details"
PEER_ID = "12345678-0000-4000-8000-000000000000"
PEER = r"""
import json
import os
import sys

def send(value):
    encoded = json.dumps(value).encode()
    sys.stdout.buffer.write(len(encoded).to_bytes(4, "big") + encoded)
    sys.stdout.buffer.flush()

def frame(kind, **payload):
    send({"type":"session","message":{"type":kind,"payload":payload}})

send({"type":"pilsner.ssh.ready","version":1,"serverInfo":{
    "status":"server_info","serverId":"inspect-peer","features":{},
}})
private = os.environ["INSPECT_PRIVATE"]
agent = json.loads(os.environ["INSPECT_SNAPSHOT"])
while raw := sys.stdin.buffer.read(4):
    req = json.loads(sys.stdin.buffer.read(int.from_bytes(raw, "big")))["message"]
    assert req["type"] == "fetch_agent_request", req
    frame("fetch_agent_response", requestId="ignored", agent=None, error=private)
    if req["agentId"] == "denied":
        frame("rpc_error", requestId=req["requestId"], error=f"Denied: {private}")
    else:
        frame("fetch_agent_response", requestId=req["requestId"], agent=agent, error=None)
"""


def exercise(binary, root):
    home, checkout = root / "home", root / "checkout"
    home.mkdir(mode=0o700)
    checkout.mkdir()
    executable = root / "fixture-never-execute"
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"codex": {
            "command": str(executable), "probe": True,
            "modes": [{"id": "review", "label": "Review", "description": PRIVATE}],
        }},
    }), encoding="utf-8")
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    def call(*args, child_env=None, fail=False, raw=False):
        proc = subprocess.run([binary, "--home", home, *args], env={**env, **(child_env or {})},
                              cwd=checkout, capture_output=True, text=True, timeout=50)
        if not raw:
            assert PRIVATE not in proc.stdout + proc.stderr, (args, proc)
        if fail:
            assert proc.returncode != 0 and not proc.stdout, (args, proc)
            return proc.stderr
        assert proc.returncode == 0 and not proc.stderr, (args, proc)
        return proc.stdout

    def data(*args, **kwargs):
        return json.loads(call("--json", *args, **kwargs))

    def formatted(identifier, **kwargs):
        return json.loads(call("agent", "inspect", identifier, "-o", "json", **kwargs))

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        first = data("workspace", "create", checkout, "--name", "First scope")["id"]
        other = data("workspace", "create", checkout, "--name", "Other scope")["id"]
        assert first != other

        def create(workspace, name):
            return data("rpc", "agent.create", json.dumps({
                "workspaceId": workspace, "provider": "codex", "title": name,
                "model": "fixture-model", "thinkingOptionId": "medium", "modeId": "review",
                "metadata": {"private": PRIVATE},
            }), raw=True)["id"]

        agent = create(first, "Local inspect fixture")
        outside = create(other, "Other workspace agent")
        raw = data("agent", "inspect", agent, raw=True)
        assert raw["id"] == agent and raw["modeId"] == "review" and raw["metadata"]["private"] == PRIVATE
        assert raw["model"] == "fixture-model"
        assert "Id" not in raw and raw == data("agent", "inspect", agent[:-4], raw=True)

        view = formatted(agent[:-4].upper())
        assert set(view) == {"Id", "Name", "Provider", "Model", "Thinking", "Status", "Archived",
                             "ArchivedAt", "Mode", "Cwd", "CreatedAt", "UpdatedAt", "LastUsage",
                             "Capabilities", "AvailableModes", "PendingPermissions", "Worktree",
                             "ParentAgentId"}
        assert view["Id"] == agent and view["Name"] == "Local inspect fixture"
        assert view["Model"] == "fixture-model" and view["Thinking"] == "medium"
        assert view["AvailableModes"] == [{"id": "review", "label": "Review"}]
        assert view["Mode"] == "review" and view["Cwd"] == str(checkout)
        assert view["Archived"] is False and view["ArchivedAt"] is None
        assert view["PendingPermissions"] == []
        assert "KEY" in call("agent", "inspect", agent)
        assert "KEY" not in call("agent", "inspect", agent, "--no-headers")
        assert "~/checkout" in call("agent", "inspect", agent, "--no-color")
        assert call("agent", "inspect", agent[:-4], "--quiet").strip() == agent
        assert call("agent", "inspect", agent, "--quiet", "--json").strip() == agent
        assert json.loads(call("agent", "inspect", agent, "--json", "-o", "json")) == view
        assert json.loads(call("-o", "yaml", "agent", "inspect", agent).split("\n", 1)[1]) == view

        ambiguous = json.loads(call("agent", "inspect", "agt_", "-o", "json", fail=True))
        assert ambiguous["error"]["code"] == "AMBIGUOUS_AGENT_ID"
        assert json.loads(call("agent", "inspect", "absent", "-o", "json", fail=True))["error"]["code"] == "AGENT_NOT_FOUND"
        assert json.loads(call("agent", "inspect", "   ", "-o", "json", fail=True))["error"]["code"] == "MISSING_AGENT_ID"

        scoped = {"PILSNER_WORKSPACE_ID": first, "PILSNER_AGENT_ID": agent,
                  "PILSNER_AGENT_SERVER_ID": endpoint["serverId"]}
        assert formatted("agt_", child_env=scoped)["Id"] == agent
        assert formatted("agt_", child_env={"PILSNER_AGENT_ID": outside})["Id"] == outside
        assert formatted("agt_", child_env={"PILSNER_WORKSPACE_ID": other})["Id"] == outside
        assert formatted(agent, child_env=scoped)["Id"] == agent
        for flags in [("--json",), ("-o", "json"), ("--quiet",)]:
            assert "not found" in call("agent", "inspect", outside, *flags, child_env=scoped, fail=True)
        call("agent", "inspect", agent, child_env={**scoped, "PILSNER_WORKSPACE_ID": other}, fail=True)
        call("agent", "inspect", agent, child_env={**scoped, "PILSNER_AGENT_SERVER_ID": "wrong-host"}, fail=True)

        assert data("agent", "archive", agent)["archived"] is True
        archived = formatted(agent)
        assert archived["Archived"] is True and archived["ArchivedAt"]
        assert archived["Capabilities"]["Streaming"] is True

    peer = root / "fixture-ssh"
    peer.write_text(f"#!{sys.executable}\n{PEER}", encoding="utf-8")
    peer.chmod(0o700)
    snapshot = {
        "id": PEER_ID, "provider": "codex", "title": "Peer fixture", "status": "running",
        "cwd": "/fixture/peer", "model": "default", "runtimeInfo": {"model": " \ufeffruntime-model\t "},
        "effectiveThinkingOptionId": "high", "createdAt": "2026-01-01T00:00:00Z",
        "updatedAt": "2026-01-01T01:00:00Z",
        "lastUsage": {"inputTokens": 7, "cachedInputTokens": 3, "totalCostUsd": 0.0025},
        "labels": {"paseo.worktree": "fixture/tree", "paseo.parent-agent-id": "parent", "custom": PRIVATE},
        "availableModes": [{"id": "review", "label": "Review", "description": PRIVATE}],
        "pendingPermissions": [
            {"id": "request-1", "name": "shell", "input": PRIVATE, "title": PRIVATE,
             "description": PRIVATE, "actions": [{"id": PRIVATE}]},
        ],
        "persistence": {"sessionId": PRIVATE}, "metadata": {"value": PRIVATE},
    }
    peer_env = {"PILSNER_SSH_EXECUTABLE": str(peer), "INSPECT_PRIVATE": PRIVATE,
                "INSPECT_SNAPSHOT": json.dumps(snapshot)}
    target = ("--host", "ssh://inspect-fixture", "agent", "inspect")
    remote = json.loads(call(*target, PEER_ID[:8], "-o", "json", child_env=peer_env))
    assert remote["Model"] == "runtime-model" and remote["Thinking"] == "high"
    assert remote["PendingPermissions"] == [{"id": "request-1", "tool": "shell"}]
    assert remote["LastUsage"] == {"InputTokens": 7, "OutputTokens": 0, "CachedTokens": 3, "CostUsd": 0.0025}
    assert remote["Worktree"] == "fixture/tree" and remote["ParentAgentId"] == "parent"
    rendered = call(*target, PEER_ID, child_env=peer_env)
    assert "$0.0025" in rendered and "request-1 (shell)" in rendered
    assert "Host could not inspect the agent" in call(*target, "denied", "-o", "json",
                                                      child_env=peer_env, fail=True)
    assert "not found" in call(*target, "wrong-id", "-o", "json", child_env=peer_env, fail=True)
    print("PASS: agent inspect scope, prefix resolution, raw and formatted views, and permission redaction")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-agent-inspect-cli-") as tmp:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(tmp))
