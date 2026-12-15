#!/usr/bin/env python3
"""Exercise local workspace and agent tools through the MCP companion's stdio."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


TOOLS = {
    "list_agents",
    "list_workspaces",
    "inspect_workspace",
    "rename_workspace",
    "update_workspace",
    "get_agent_status",
    "update_agent",
}


def exercise(binary: Path, root: Path) -> None:
    mcp = binary.with_name("pilsner-mcp")
    assert mcp.is_file(), "Build pilsner-mcp alongside the CLI before running this fixture"
    home = root / "home"
    workspace_dir = root / "Shared directory"
    home.mkdir(mode=0o700)
    workspace_dir.mkdir()
    fixture = Path(__file__).resolve().parents[1] / "apps/workspace/scripts/test-support/options-provider.py"
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {
                "command": sys.executable, "args": ["-B", str(fixture), str(root)],
                "probe": True, "modes": [{"id": "review", "label": "Review", "args": []}],
            },
            **{name: {"disabled": True} for name in ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }), encoding="utf-8")
    env = {
        key: value
        for key, value in os.environ.items()
        if key in {"PATH", "LANG", "TMPDIR"}
    }
    env.update(HOME=str(root), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

    def cli(*args):
        result = subprocess.run(
            [binary, "--home", home, "--json", *args],
            env=env,
            capture_output=True,
            text=True,
            timeout=20,
        )
        assert result.returncode == 0, (args, result.stderr)
        return json.loads(result.stdout)

    def rpc(method, params, workspace_context=None, caller=None):
        requests = [
            {
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": {"name": "workspace-fixture", "version": "1"},
                },
            },
            {"method": "notifications/initialized"},
            {"id": 2, "method": method, "params": params},
        ]
        batch = "".join(
            json.dumps({"jsonrpc": "2.0", **request}) + "\n" for request in requests
        )
        process = subprocess.run(
            [mcp, "--home", home, "--cli", binary]
            + (["--workspace-id", workspace_context] if workspace_context else []),
            input=batch,
            env={**env, "PILSNER_AGENT_ID": caller} if caller else env,
            capture_output=True,
            text=True,
            timeout=25,
        )
        assert process.returncode == 0, process.stderr
        replies = [json.loads(line) for line in process.stdout.splitlines()]
        assert [reply["id"] for reply in replies] == [1, 2], replies
        assert all(reply["jsonrpc"] == "2.0" for reply in replies)
        assert replies[0]["result"]["protocolVersion"] == "2025-06-18", replies[0]
        return replies[1]

    def tool(name, /, *, fail=False, workspace_context=None, caller=None, **arguments):
        reply = rpc("tools/call", {"name": name, "arguments": arguments}, workspace_context, caller)
        if fail:
            assert "error" in reply or reply.get("result", {}).get("isError") is True, (
                name,
                arguments,
                reply,
            )
            return
        result = reply["result"]
        assert not result.get("isError"), (name, arguments, reply)
        data = result["structuredContent"]
        assert isinstance(data, dict) and "result" not in data, (name, data)
        return data

    def inspect(workspace_id):
        record = tool("inspect_workspace", workspaceId=workspace_id)
        assert record["workspaceId"] == workspace_id
        assert record["cwd"] == str(workspace_dir)
        assert record["isolation"] == "local"
        assert isinstance(record["labels"], list)
        assert isinstance(record["metadata"], dict)
        return record

    def create_agent(workspace_id, title):
        return cli(
            "rpc",
            "agent.create",
            json.dumps({"workspaceId": workspace_id, "provider": "codex", "title": title}),
        )["id"]

    def agent_status(agent_id, workspace_id):
        data = tool("get_agent_status", agentId=agent_id)
        assert data["status"] == "idle", data
        snapshot = data["snapshot"]
        assert snapshot["id"] == agent_id
        assert snapshot["workspaceId"] == workspace_id
        return snapshot

    def stored_projection(snapshot):
        # These capabilities are populated by directory-scoped discovery and
        # start cold after a restart. The agent's selected options are durable.
        return {k: v for k, v in snapshot.items() if k not in {"features", "controls"}}

    endpoint = home / "runtime/endpoint.json"
    started = False
    try:
        host = cli("daemon", "start")
        started = True
        first = cli("--key", "mcp-first", "workspace", "create", workspace_dir)["id"]
        second = cli("--key", "mcp-second", "workspace", "create", workspace_dir)["id"]
        archived = cli("--key", "mcp-archived", "workspace", "create", workspace_dir)["id"]
        assert len({first, second, archived}) == 3
        cli("workspace", "archive", archived)
        first_agent = create_agent(first, "First agent")
        second_agent = create_agent(second, "Second agent")

        tools = rpc("tools/list", {})["result"]["tools"]
        assert TOOLS <= {entry["name"] for entry in tools}
        tool("inspect_workspace", fail=True)
        assert tool("inspect_workspace", workspace_context=first)["workspaceId"] == first
        legacy = rpc("tools/call", {"name": "list_workspaces", "arguments": {"archived": True}})
        assert [row["id"] for row in legacy["result"]["structuredContent"]["result"]] == [archived]
        listing = tool("list_workspaces", limit=1)
        assert listing["totalCount"] == 2 and listing["hasMore"] is True, listing
        assert len(listing["workspaces"]) == 1
        listing = tool("list_workspaces", cwd=str(workspace_dir))
        assert {row["workspaceId"] for row in listing["workspaces"]} == {first, second}
        before = inspect(first)
        untouched = inspect(second)
        assert before["name"] == workspace_dir.name and before["title"] is None

        result = tool("rename_workspace", workspaceId=first, title="  MCP rename  ")
        assert result == {"success": True, "workspaceId": first, "title": "MCP rename"}
        renamed = inspect(first)
        assert renamed["name"] == "MCP rename" and renamed["title"] == "MCP rename"

        data = tool(
            "update_workspace",
            workspaceId=first,
            title="Delivery notes",
            metadata={
                "summary": "Orchardmarker work",
                "notes": {"keep": True, "replace": 1},
                "removeMe": ["one"],
            },
        )
        assert data["workspaceId"] == first
        assert data["title"] == "Delivery notes"
        assert data["metadata"]["notes"] == {"keep": True, "replace": 1}
        patched = inspect(first)
        assert patched["title"] == "Delivery notes"
        assert patched["metadata"]["removeMe"] == ["one"]
        listing = tool("list_workspaces", query="Orchardmarker")
        assert [row["workspaceId"] for row in listing["workspaces"]] == [first]
        assert listing["totalCount"] == 1 and listing["hasMore"] is False

        tool(
            "update_workspace",
            workspaceId=first,
            title="Must never be stored",
            metadata=["not a patch"],
            fail=True,
        )
        assert inspect(first) == patched
        tool("update_workspace", workspaceId=first, fail=True)
        tool("rename_workspace", workspaceId=first, title=" \t ", fail=True)
        tool("list_workspaces", limit=101, fail=True)
        for bad in (archived, first_agent, "ws_00000000000000000000000000000000"):
            tool("inspect_workspace", workspaceId=bad, fail=True)
            tool("rename_workspace", workspaceId=bad, title="Refused", fail=True)
            tool("update_workspace", workspaceId=bad, metadata={"refused": True}, fail=True)
        assert inspect(first) == patched
        assert inspect(second) == untouched

        original_agent = agent_status(second_agent, second)
        original_record = cli("rpc", "agent.get", json.dumps({"id": second_agent}))
        assert tool("get_agent_status", agentId=first_agent[:16])["snapshot"]["id"] == first_agent
        tool("get_agent_status", agentId="First agent", fail=True)
        tool("update_agent", agentId="First agent", name="Refused fallback", fail=True)
        tool("update_agent", agentId=first_agent, name="Refused reserved label",
             labels={" Paseo.parent-agent-id ": second_agent}, fail=True)
        for invalid in ({"thinkingOptionId": "unsupported"}, {"modeId": "unknown"},
                        {"model": "options-fixture", "features": {"service_tier": "unknown"}},
                        {"features": {"untrusted": True}}, {"command": "invalid"}):
            tool("update_agent", agentId=first_agent, name="Refused runtime settings",
                 labels={"unexpected": "partial"}, settings=invalid, fail=True)
        tool("update_agent", agentId=first_agent[:16], name="Refused self-mode",
             caller=first_agent, settings={"modeId": "review"}, fail=True)
        assert agent_status(first_agent, first)["title"] == "First agent"
        assert not agent_status(first_agent, first)["labels"]
        assert tool("update_agent", agentId=first_agent, labels={"phase": "draft", "keep": "yes"}) == {
            "success": True
        }
        settings = {"modeId": "review", "model": "options-fixture", "thinkingOptionId": "medium",
                    "features": {"plan_mode": True, "service_tier": "priority"}}
        assert tool("update_agent", agentId=first_agent[:16], name="Agent renamed",
                    labels={"phase": "done"}, settings=settings) == {"success": True}
        updated = agent_status(first_agent, first)
        assert updated["title"] == "Agent renamed"
        assert updated["labels"] == {"phase": "done", "keep": "yes"}
        assert updated["currentModeId"] == "review" and updated["model"] == "options-fixture"
        assert updated["thinkingOptionId"] == "medium" and updated["options"] == settings["features"]
        page = tool("list_agents", cwd="~/Shared directory", limit=1)
        assert page["totalCount"] == 2 and page["hasMore"] and len(page["agents"]) == 1, page
        hits = tool("list_agents", query="renamed codex/options", statuses=["idle"],
                    labels={"phase": "done"}, workspaceId=first)
        assert hits["totalCount"] == 1 and not hits["hasMore"], hits
        hit = hits["agents"][0]
        assert hit["agentId"] == first_agent and hit["provider"] == "codex/options-fixture"
        assert hit["labels"] == updated["labels"] and "sessionId" not in hit and "metadata" not in hit
        assert tool("list_agents", statuses=["running"])["agents"] == []
        for bad in ({"statuses": ["unknown"]}, {"labels": {"x": 3}}, {"limit": 101},
                    {"archived": True, "query": "renamed"}, {"includeArchived": "yes"}):
            tool("list_agents", **bad, fail=True)
        legacy = rpc("tools/call", {"name": "list_agents", "arguments": {"archived": False}})
        assert len(legacy["result"]["structuredContent"]["result"]) == 2
        tool("update_agent", agentId=first_agent, caller=first_agent,
             settings={"features": {"plan_mode": None}}, name="Refused plan exit", fail=True)
        assert agent_status(first_agent, first) == updated
        tool("update_agent", agentId=first_agent, labels={"phase": 42}, fail=True)
        tool("get_agent_status", agentId=first, fail=True)
        tool("update_agent", agentId=first, name="Wrong target", fail=True)
        assert agent_status(first_agent, first)["labels"] == updated["labels"]
        other = agent_status(second_agent, second)
        assert stored_projection(other) == stored_projection(original_agent), (other, original_agent)
        assert other["controls"] == updated["controls"] and other["options"] == {}
        assert cli("rpc", "agent.get", json.dumps({"id": second_agent})) == original_record

        assert cli("daemon", "restart")["serverId"] == host["serverId"]
        assert inspect(first)["metadata"]["summary"] == "Orchardmarker work"
        assert inspect(first)["title"] == "Delivery notes"
        assert stored_projection(agent_status(first_agent, first)) == stored_projection(updated)
        assert tool("update_agent", agentId=first_agent, settings={
            "model": None, "thinkingOptionId": None,
            "features": {"plan_mode": None, "service_tier": None},
        }) == {"success": True}
        cleared = agent_status(first_agent, first)
        assert cleared["model"] is None and cleared["thinkingOptionId"] is None
        assert cleared["options"] == {} and cleared["currentModeId"] == "review"
        assert cleared["title"] == updated["title"] and cleared["labels"] == updated["labels"]

        reset = tool(
            "update_workspace",
            workspaceId=first,
            title=None,
            metadata={"removeMe": None, "notes": {"replace": 2}},
        )
        assert reset["workspaceId"] == first and reset["title"] is None
        assert "removeMe" not in reset["metadata"]
        assert reset["metadata"]["notes"] == {"replace": 2}
        assert reset["metadata"]["summary"] == "Orchardmarker work"
        final = inspect(first)
        assert final["name"] == workspace_dir.name and final["title"] is None
        assert "removeMe" not in final["metadata"]
        assert inspect(second) == untouched

        cli("daemon", "restart")
        assert agent_status(first_agent, first) == cleared
        assert inspect(first)["metadata"]["notes"] == {"replace": 2}
        assert inspect(first)["title"] is None
        assert "removeMe" not in inspect(first)["metadata"]
        print("PASS: pinned MCP workspace and agent tools, isolation and persistence")
    finally:
        if started or endpoint.exists():
            cli("daemon", "stop")
            deadline = time.monotonic() + 5
            while endpoint.exists() and time.monotonic() < deadline:
                time.sleep(0.05)
            assert not endpoint.exists(), "Fixture daemon did not stop"


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-mcp-workspace-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
