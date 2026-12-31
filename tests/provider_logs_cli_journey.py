#!/usr/bin/env python3
"""Qualify projected tool logs through offline instances of the Rust provider adapters."""
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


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
        if args == ["--version"]:
            print("1.19.6")
            return
        assert args == ["run", "--format", "json", "--dir", str(Path.cwd()), "--", "show tool activity"], args
        emit(type="step_start", sessionID=session)
        for i, status in enumerate(("completed", "error")):
            emit(type="tool_use", sessionID=session, part={
                "type": "tool", "id": f"part-{i}", "sessionID": session,
                "callID": f"{NATIVE_ID}-{i}", "tool": "bash",
                "state": {"status": status, "input": {"command": PRIVATE}, "output": PRIVATE, "error": PRIVATE},
            })
        emit(type="step_finish", sessionID=session)
    elif adapter == "claude":
        assert "--include-partial-messages" in args and "--permission-prompt-tool=stdio" in args
        init = read()
        assert init["type"] == "control_request" and init["request"]["subtype"] == "initialize"
        emit(type="control_response", response={
            "subtype": "success", "request_id": init["request_id"], "response": {},
        })
        prompt = read()["message"]["content"][0]["text"]
        assert prompt in ("show tool activity", "show more tool activity")
        run = 1 if prompt == "show tool activity" else 2
        ids = [f"{NATIVE_ID}-{run}-{n}" for n in range(3)]
        emit(type="system", subtype="init", session_id=session)
        for call, name in zip(ids, ("Read", "Glob", "Edit")):
            emit(type="stream_event", session_id=session, event={
                "type": "content_block_start", "content_block": {
                    "type": "tool_use", "id": call, "name": name, "input": {"path": PRIVATE},
                },
            })
        emit(type="stream_event", session_id=session, event={
            "type": "content_block_delta", "delta": {"type": "input_json_delta", "partial_json": PRIVATE},
        })
        emit(type="user", session_id=session, message={"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": ids[0], "is_error": True, "content": PRIVATE},
            {"type": "text", "text": PRIVATE},
            {"type": "tool_result", "content": PRIVATE},
            {"type": "tool_result", "tool_use_id": ids[1], "content": PRIVATE},
            {"type": "tool_result", "tool_use_id": "x" * 513, "content": PRIVATE},
            {"type": "tool_result", "tool_use_id": ids[2], "is_error": True, "content": PRIVATE},
        ]}, tool_use_result={"content": PRIVATE})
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

    def projected(agent, filter, *options):
        data = cli("logs", agent, "--filter", filter, *options)
        assert data["agentId"] == agent
        return data["items"]

    expected = {
        "acp": [("Bash", "running"), ("Tool", "completed")],
        "pi": [("read", "running"), ("read", "completed")],
        "omp": [("read", "running"), ("read", "failed")],
        "claude": [("Read", "running"), ("Glob", "running"), ("Edit", "running"),
                   ("Tool", "failed"), ("Tool", "completed"), ("Tool", "failed")],
        "opencode": [("bash", "completed"), ("bash", "failed")],
    }
    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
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
            if adapter == "claude":
                assert len({item["callId"] for item in tools[:3]}) == 3
                assert [item["callId"] for item in tools[:3]] == [item["callId"] for item in tools[3:]]
                assert projected(agent, "tools", "--tail", "2") == tools[-2:]
                assert projected(agent, "tools", "--tail", "4") == tools[-4:]
                assert projected(agent, "errors") == []
                claude_agent = agent
                first_tools = tools
            else:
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

        token = (home / "runtime/local-credential").read_text().strip()
        raw = cli("logs", claude_agent)
        source, = [row["seq"] for row in raw if row["kind"] == "native" and row["data"]["kind"] == "user"]
        with Wire(endpoint["listen"], token, "batched-logs") as wire:
            for projection in ("canonical", "projected"):
                for activity in (False, True):
                    query = {"logActivity": True} if activity else {}
                    request_id = f"{projection}-{activity}"
                    wire.send("fetch_agent_timeline_request", agentId=claude_agent, direction="tail",
                              projection=projection, requestId=request_id, limit=50, **query)
                    page = wire.receive("fetch_agent_timeline_response", request_id)
                    assert page["error"] is None
                    rows = [row for row in page["entries"] if row["seqStart"] == source]
                    if activity:
                        row, = rows
                        assert row["seqEnd"] == source
                        assert row["sourceSeqRanges"] == [{"startSeq": source, "endSeq": source}]
                        assert [row["item"], *row["additionalLogItems"]] == first_tools[3:]
                        assert PRIVATE not in json.dumps(row) and NATIVE_ID not in json.dumps(row)
                    else:
                        assert not rows and all("additionalLogItems" not in row for row in page["entries"])

        out, err = root / "claude-follow.out", root / "claude-follow.err"

        def followed():
            return [json.loads(line) for line in out.read_text().splitlines() if line.endswith("}")]

        def wait_for_count(count):
            deadline = time.monotonic() + 18
            while len(items := followed()) < count:
                assert process.poll() is None and time.monotonic() < deadline, err.read_text()
                time.sleep(.05)
            return items

        with out.open("w") as stdout, err.open("w") as stderr:
            process = subprocess.Popen(
                [binary, "--home", home, "--json", "logs", claude_agent, "--follow", "--filter", "tools",
                 "--tail", "2"], env=env, cwd=workspace, stdout=stdout, stderr=stderr,
            )
        try:
            assert wait_for_count(2) == first_tools[-2:]
            assert daemon.restart()["serverId"] == endpoint["serverId"]
            cli("send", claude_agent, "show more tool activity")
            assert cli("wait", claude_agent)["status"] == "idle"
            wait_for_count(8)
            all_tools = projected(claude_agent, "tools")
            second_tools = all_tools[len(first_tools):]
            assert all_tools[:len(first_tools)] == first_tools
            assert [(row["name"], row["status"]) for row in second_tools] == expected["claude"]
            assert {row["callId"] for row in first_tools}.isdisjoint(row["callId"] for row in second_tools)
            process.send_signal(signal.SIGINT)
            assert process.wait(timeout=10) == 0 and not err.read_text(), err.read_text()
            assert followed() == first_tools[-2:] + second_tools
            assert PRIVATE not in out.read_text() and NATIVE_ID not in out.read_text()
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)
        print("PASS: Claude batches share one source cursor across filtered history and reconnect", flush=True)


if __name__ == "__main__":
    if len(sys.argv) > 2 and sys.argv[1] == "--provider":
        provider(sys.argv[2], sys.argv[3:])
    elif len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="pilsner-provider-logs-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
