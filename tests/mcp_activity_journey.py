#!/usr/bin/env python3
"""Check activity and mode via a local daemon and the MCP stdio companion."""

from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost


PRIVATE = "synthetic-private-provider-payload"


def exercise(binary: Path, root: Path) -> None:
    mcp = binary.with_name("pilsner-mcp")
    assert mcp.is_file(), "Build pilsner-mcp alongside the CLI before running"
    home = root / "home"
    cwd = root / "workspace"
    home.mkdir(mode=0o700)
    cwd.mkdir()
    fixture = Path(__file__).resolve().with_name("crash_provider.py")
    modes = [{"id": value, "label": value.title(), "args": []}
             for value in ("write", "review", "audit", "other")]
    provider = {
        "command": sys.executable,
        "args": ["-B", str(fixture), str(root)],
        "probe": False,
        "modes": modes,
    }
    transitions = {"write": ["review", "audit"], "review": ["audit"]}
    ceiling = {
        **provider, "adapter": "codex", "defaultModeId": "write",
        "agentModeTransitions": transitions,
    }
    config = {
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": provider,
            "codex-ceiling": ceiling,
            **{name: {"disabled": True} for name in
               ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }

    def write_config():
        (home / "config.json").write_text(json.dumps(config), encoding="utf-8")

    write_config()
    env = {
        "PATH": os.defpath, "HOME": str(root), "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
    }

    def cli(*args):
        reply = subprocess.run(
            [binary, "--home", home, "--json", *args], env=env, text=True,
            capture_output=True, timeout=20,
        )
        if reply.returncode != 0:
            log = daemon.log
            raise AssertionError((args, reply.stderr, log.read_text() if log.exists() else ""))
        return json.loads(reply.stdout)

    def host_rpc(method, **args):
        return cli("rpc", method, json.dumps(args))

    def mcp_rpc(method, params, *, workspace=None, caller=None):
        requests = [{
            "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                       "clientInfo": {"name": "activity-fixture", "version": "1"}},
        }, {"id": 2, "method": method, "params": params}]
        batch = "".join(json.dumps({"jsonrpc": "2.0", **req}) + "\n" for req in requests)
        reply = subprocess.run(
            [mcp, "--home", home, "--cli", binary]
            + (["--workspace-id", workspace] if workspace else []),
            env={**env, "PILSNER_AGENT_ID": caller} if caller else env,
            input=batch, text=True, capture_output=True, timeout=25,
        )
        assert reply.returncode == 0, reply.stderr
        responses = [json.loads(line) for line in reply.stdout.splitlines()]
        assert [res["id"] for res in responses] == [1, 2], responses
        assert responses[0]["result"]["protocolVersion"] == "2025-06-18"
        return responses[1]

    def tool(name, /, *, fail=False, workspace=None, caller=None, **args):
        reply = mcp_rpc("tools/call", {"name": name, "arguments": args},
                        workspace=workspace, caller=caller)
        result = reply.get("result", {})
        if fail:
            assert "error" in reply or result.get("isError"), (args, reply)
            return
        assert not result.get("isError") and "structuredContent" in result, (args, reply)
        return result["structuredContent"]

    def activity(agent_id, /, **options):
        return tool("get_agent_activity", agentId=agent_id, **options)

    def mode(agent_id, desired, /, **options):
        return tool("set_agent_mode", agentId=agent_id, modeId=desired, **options)

    def create(ws, title, *, profile="codex", **settings):
        return host_rpc("agent.create", workspaceId=ws, provider=profile,
                        title=title, **settings)["id"]

    with FixtureHost(binary, home, env) as daemon:
        host = daemon.start()
        first = cli("--key", "activity-first", "workspace", "create", cwd)["id"]
        second = cli("--key", "activity-second", "workspace", "create", cwd)["id"]
        agent = create(first, "Activity fixture")
        peer = create(second, "Separate workspace")
        bounded = create(first, "Self mode ceiling", profile="codex-ceiling")
        planned = create(first, "Planning invariant", profile="codex-ceiling", modeId="write")
        unbounded = create(first, "Same modes, no declaration", modeId="write")

        tools = {entry["name"]: entry for entry in mcp_rpc("tools/list", {})["result"]["tools"]}
        assert tools["get_agent_activity"]["annotations"]["readOnlyHint"]
        assert not tools["set_agent_mode"]["annotations"]["readOnlyHint"]

        empty = {"agentId": agent, "updateCount": 0, "currentModeId": None,
                 "content": "Showing all 0 activities\n\nNo activity to display."}
        assert activity(agent[:16], workspace=first) == empty
        assert activity(agent.upper()) == empty
        activity("Activity fixture", fail=True)
        activity("agt_", fail=True)
        activity(peer, workspace=first, fail=True)
        activity(agent, limit="1", fail=True)
        mode(peer, "review", workspace=first, fail=True)
        mode(agent[:16], "review", workspace=first, caller=agent, fail=True)
        mode(agent, "unknown-mode", fail=True)
        mode(agent, "review", callerAgentId=peer, fail=True)
        assert activity(agent) == empty

        assert mode(agent[:16], "review", workspace=first) == {
            "success": True, "newMode": "review",
        }
        assert activity(agent) == {**empty, "currentModeId": "review"}

        mode(unbounded, "review", caller=unbounded, fail=True)
        assert activity(unbounded)["currentModeId"] == "write"
        mode(bounded, "other", caller=bounded, fail=True)
        mode(bounded, "unknown-mode", caller=bounded, fail=True)
        mode(bounded, "review", workspace=second, caller=bounded, fail=True)
        assert activity(bounded)["currentModeId"] is None
        assert mode(bounded[:16], "review", workspace=first, caller=bounded) == {
            "success": True, "newMode": "review",
        }
        mode(bounded, "write", caller=bounded.upper(), fail=True)
        assert activity(bounded)["currentModeId"] == "review"

        for invalid in (
            {"review": ["unknown-mode"]},
            {"write": ["review"], "review": ["audit"]},
            {"write": ["review"], "review": ["write"]},
        ):
            ceiling["agentModeTransitions"] = invalid
            write_config()
            reply = subprocess.run(
                [binary, "--home", home, "--json", "daemon", "reload"], env=env,
                text=True, capture_output=True, timeout=20,
            )
            assert reply.returncode != 0 and "agentModeTransitions" in reply.stderr, reply

        assert mode(bounded, "audit", caller=bounded) == {"success": True, "newMode": "audit"}
        ceiling["agentModeTransitions"] = {}
        write_config()
        assert cli("daemon", "reload")["reloaded"]
        mode(planned, "review", caller=planned, fail=True)
        assert mode(bounded, "write") == {"success": True, "newMode": "write"}
        ceiling["agentModeTransitions"] = transitions
        write_config()
        assert cli("daemon", "reload")["reloaded"]
        assert mode(bounded, "audit", caller=bounded) == {"success": True, "newMode": "audit"}
        assert not (root / "provider.jsonl").exists(), "Tool started an idle provider"

        host_rpc("agent.send", id=agent, prompt="synthetic activity prompt")
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            summary = activity(agent)
            if ("completed: synthetic activity prompt" in summary["content"]
                    and host_rpc("agent.get", id=agent)["status"] == "idle"):
                break
            time.sleep(0.03)
        else:
            raise AssertionError(summary)
        assert summary == {
            "agentId": agent, "updateCount": 2, "currentModeId": "review",
            "content": "Showing all 2 activities\n\n[User] synthetic activity prompt"
                       "\ncompleted: synthetic activity prompt",
        }
        assert activity(agent, limit=1)["content"] == (
            "Showing 1 of 2 activities (limited to 1)\n\ncompleted: synthetic activity prompt"
        )
        assert activity(agent, limit=0) == summary
        assert activity(agent, limit=1.9)["content"].startswith("Showing 1 of 2 activities")
        assert activity(agent, limit=-2) == summary

        # Add normalized lifecycle and retirement records to the fixture database while stopped.
        # The synthetic provider emits real text but does not emit canonical tool rows.
        daemon.stop()
        with closing(sqlite3.connect(home / "data/pilsner.db")) as db, db:
            # Seed an already enabled native planning option without model discovery.
            db.execute("UPDATE agents SET provider_options=? WHERE id=?",
                       (json.dumps({"plan_mode": True}, separators=(",", ":")), planned))
            seq, = db.execute(
                "SELECT max(seq) FROM timeline WHERE agent_id=?", (agent,),
            ).fetchone()
            rows = [
                ("tool_call", {"callId": "tool", "name": "Bash", "status": "running",
                               "detail": {"command": PRIVATE}}),
                ("reasoning_delta", {"text": "fixture "}),
                ("reasoning_delta", {"text": "thought"}),
                ("tool_call", {"callId": "tool", "name": "Bash", "status": "completed",
                               "detail": {"output": PRIVATE}}),
                ("assistant_message", {"text": "retired private reply"}),
                ("rewind", {"retireFromSeq": seq + 5}),
                ("assistant_message", {"text": "replacement"}),
                ("native", {"text": PRIVATE}),
                ("failed", {"message": PRIVATE}),
            ]
            db.executemany(
                "INSERT INTO timeline (agent_id,seq,kind,data,retired_by) VALUES (?,?,?,?,?)",
                [(agent, seq + i, kind, json.dumps(data), seq + 6 if i == 5 else None)
                 for i, (kind, data) in enumerate(rows, 1)],
            )
        restarted = daemon.start()
        assert restarted["serverId"] == host["serverId"]
        assert activity(bounded)["currentModeId"] == "audit"
        mode(bounded, "review", caller=bounded, fail=True)
        for value in (False, None):
            tool("update_agent", agentId=planned, caller=planned, fail=True,
                 settings={"modeId": "review", "features": {"plan_mode": value}})
            assert activity(planned)["currentModeId"] == "write"
        assert mode(planned, "review", caller=planned) == {"success": True, "newMode": "review"}
        assert host_rpc("agent.get", id=planned)["providerOptions"] == {"plan_mode": True}
        summary = activity(agent)
        assert summary["updateCount"] == 8, summary
        assert summary["currentModeId"] == "review"
        assert summary["content"] == (
            "Showing all 6 activities\n\n[User] synthetic activity prompt\n"
            "completed: synthetic activity prompt\n[Shell]\n[Thought] fixture thought\n"
            "replacement\n[Error] Agent failed"
        ), summary
        assert PRIVATE not in summary["content"]
        assert activity(agent, limit=3)["content"] == (
            "Showing 4 of 6 activities (limited to 3)\n\n[Shell]\n[Thought] fixture thought\n"
            "replacement\n[Error] Agent failed"
        )
        cli("rpc", "agent.archive", json.dumps({"id": agent}))
        assert activity(agent) == summary
        mode(agent, "review", fail=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-mcp-activity-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
    print("PASS MCP activity and mode: projection, scopes, mode ceiling, private data, restart")
