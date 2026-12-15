#!/usr/bin/env python3
"""Qualify projected tool logs through offline instances of the Rust provider adapters."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost


PRIVATE = "private-fixture-log-material"
NATIVE_ID = "private-native-tool-id"
NATIVE_APPROVAL = "private-native-permission-id"


def emit(**frame):
    print(json.dumps(frame), flush=True)


def read():
    return json.loads(sys.stdin.readline())


def provider(adapter, args):
    session = f"fixture-{adapter}"
    if adapter == "acp":
        assert not args, args

        def reply(req, **result):
            emit(jsonrpc="2.0", id=req["id"], result=result)

        def change(update, **fields):
            emit(jsonrpc="2.0", method="session/update", params={
                "sessionId": session, "update": {"sessionUpdate": update, **fields},
            })

        req = read()
        assert req["method"] == "initialize"
        reply(req, protocolVersion=1)
        req = read()
        assert req["method"] == "session/new" and req["params"]["cwd"] == os.getcwd()
        reply(req, sessionId=session)
        prompt = read()
        assert prompt["method"] == "session/prompt"
        change("tool_call", toolCallId=NATIVE_ID, kind="execute", status="pending",
               title=PRIVATE, rawInput={"command": PRIVATE})
        # An ACP update without a status carries details only.
        change("tool_call_update", toolCallId=NATIVE_ID, title=PRIVATE, rawOutput={"data": PRIVATE})
        # The adapter must reject events for a different session at the boundary.
        emit(jsonrpc="2.0", method="session/update", params={
            "sessionId": "another-session", "update": {
                "sessionUpdate": "tool_call", "toolCallId": "wrong-id", "kind": "delete",
                "status": "completed",
            },
        })
        emit(jsonrpc="2.0", id=NATIVE_APPROVAL, method="session/request_permission", params={
            "sessionId": session, "toolCall": {"toolCallId": NATIVE_ID, "kind": "execute", "title": PRIVATE},
            "options": [{"optionId": PRIVATE, "kind": "allow_once", "name": PRIVATE}],
        })
        decision = read()
        assert decision == {"jsonrpc": "2.0", "id": NATIVE_APPROVAL, "result": {
            "outcome": {"outcome": "selected", "optionId": PRIVATE},
        }}, decision
        change("tool_call_update", toolCallId=NATIVE_ID, status="completed",
               content=[{"type": "content", "content": {"type": "text", "text": PRIVATE}}])
        reply(prompt, stopReason="end_turn")
    elif adapter in ("pi", "omp"):
        assert args == ["--mode", "rpc" if adapter == "pi" else "rpc-ui"], args
        state = read()
        assert state["type"] == "get_state"
        emit(type="response", command="get_state", id=state["id"], success=True,
             data={"sessionId": session})
        prompt = read()
        assert prompt["type"] == "prompt"
        emit(type="response", command="prompt", id=prompt["id"], success=True)
        emit(type="tool_execution_start", toolCallId=NATIVE_ID, toolName="read", args={"path": PRIVATE})
        emit(type="tool_execution_update", toolCallId=NATIVE_ID, toolName="read",
             partialResult={"content": PRIVATE})
        emit(type="tool_execution_end", toolCallId=NATIVE_ID, toolName="read",
             result={"content": PRIVATE}, isError=adapter == "omp")
        emit(type="agent_end", messages=[{"role": "assistant", "stopReason": "stop"}])
        # The adapter collects usage after settlement.
        stats = read()
        assert stats["type"] == "get_session_stats", stats
        emit(type="response", command=stats["type"], id=stats["id"], success=True,
             data={"contextUsage": {"tokens": 10, "contextWindow": 100}})
    elif adapter == "opencode":
        assert args == ["run", "--format", "json", "--", "show tool activity"], args
        emit(type="step_start", sessionID=session)
        for i, status in enumerate(("completed", "error")):
            emit(type="tool_use", sessionID=session, part={
                "type": "tool", "id": f"part-{i}", "sessionID": session,
                "callID": f"{NATIVE_ID}-{i}", "tool": "bash",
                "state": {"status": status, "input": {"command": PRIVATE}, "output": PRIVATE, "error": PRIVATE},
            })
        emit(type="step_finish", sessionID=session)
    elif adapter == "claude":
        assert "--include-partial-messages" in args, args
        assert read()["message"]["content"][0]["text"] == "show tool activity"
        emit(type="system", subtype="init", session_id=session)
        emit(type="stream_event", session_id=session, event={
            "type": "content_block_start", "content_block": {
                "type": "tool_use", "id": NATIVE_ID, "name": "Read", "input": {"path": PRIVATE},
            },
        })
        emit(type="stream_event", session_id=session, event={
            "type": "content_block_delta", "delta": {"type": "input_json_delta", "partial_json": PRIVATE},
        })
        emit(type="user", session_id=session, message={"role": "user", "content": [{
            "type": "tool_result", "tool_use_id": NATIVE_ID, "is_error": True, "content": PRIVATE,
        }]}, tool_use_result={"content": PRIVATE})
        emit(type="result", session_id=session, subtype="success", result="Done")
    else:
        raise AssertionError(adapter)


def exercise(binary, root):
    home, workspace = root / "home", root / "workspace"
    home.mkdir(mode=0o700)
    workspace.mkdir(mode=0o700)
    profiles = {
        "copilot": "acp",
        "fixture-pi": "pi",
        "omp": "omp",
        "fixture-claude": "claude",
        "opencode": "opencode",
    }
    settings = {key: {"disabled": True} for key in ("codex", "claude", "pi")}
    for name, adapter in profiles.items():
        settings[name] = {
            "command": sys.executable, "probe": False,
            "args": ["-B", str(Path(__file__).resolve()), "--provider", adapter],
        }
        if name.startswith("fixture-"):
            settings[name]["adapter"] = adapter
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "providers": settings,
    }), encoding="utf-8")
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}

    def cli(*args, output="--json"):
        reply = subprocess.run([binary, "--home", home, output, *args], env=env, cwd=workspace,
                               capture_output=True, text=True, timeout=30)
        assert reply.returncode == 0 and not reply.stderr, (args, reply)
        return json.loads(reply.stdout)

    def projected(agent, filter):
        data = cli("logs", agent, "--filter", filter)
        assert data["agentId"] == agent
        return data["items"]

    expected = {
        "acp": [("Bash", "running"), ("Tool", "completed")],
        "pi": [("read", "running"), ("read", "completed")],
        "omp": [("read", "running"), ("read", "failed")],
        "claude": [("Read", "running"), ("Tool", "failed")],
        "opencode": [("bash", "completed"), ("bash", "failed")],
    }
    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
        wid = cli("workspace", "create", workspace)["id"]
        for name, adapter in profiles.items():
            agent = cli("run", "--workspace", wid, "--provider", name, "--no-wait", "show tool activity")["id"]
            permission = None
            if adapter == "acp":
                deadline = time.monotonic() + 15
                while not (items := projected(agent, "permissions")):
                    assert time.monotonic() < deadline, (cli("logs", agent), daemon.log.read_text())
                    time.sleep(.05)
                requested = items[0]
                permission = requested["requestId"]
                assert items == [{"type": "permission_requested", "requestId": permission, "kind": "command"}]
                cli("permit", "allow", agent, permission)
            state = cli("wait", agent)
            assert state["status"] == "idle" and state["sessionId"] == f"fixture-{adapter}", state
            tools = projected(agent, "tools")
            assert [(item["name"], item["status"]) for item in tools] == expected[adapter], (name, tools)
            assert all(set(item) == {"type", "callId", "name", "status", "detail", "error"} and
                       item["type"] == "tool_call" and item["detail"] == {"type": "plain_text"} and
                       item["error"] is None and re.fullmatch(r"[0-9a-f]{64}", item["callId"])
                       for item in tools), tools
            assert (tools[0]["callId"] != tools[1]["callId"]) == (adapter == "opencode"), tools
            permissions = projected(agent, "permissions")
            if permission:
                assert permissions == [requested, {"type": "permission_resolved", "requestId": permission,
                                       "choice": "allow_once", "reason": "explicit"}], permissions
            else:
                assert not permissions, permissions
            summary = json.dumps(cli("logs", agent, "--tail", "1000"))
            assert all(private not in summary for private in (PRIVATE, NATIVE_ID, NATIVE_APPROVAL)), name
            assert PRIVATE in json.dumps(cli("logs", agent)), name
            print(f"PASS: {name} ({adapter}) native tool activity and private field omission", flush=True)


if __name__ == "__main__":
    if len(sys.argv) > 2 and sys.argv[1] == "--provider":
        provider(sys.argv[2], sys.argv[3:])
    elif len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="pilsner-provider-logs-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
