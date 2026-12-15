#!/usr/bin/env python3
"""Exercise agent actions over MCP stdio with a synthetic Codex app server."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost


def provider(root, mode=None):
    agent = os.environ["PILSNER_AGENT_ID"]
    pid = os.getpid()
    thread, turn = f"thread-{agent}", f"turn-{pid}"

    def emit(**value):
        print(json.dumps({"jsonrpc": "2.0", **value}), flush=True)

    def notify(method, **params):
        emit(method=method, params={"threadId": thread, **params})

    active_prompt = None
    with (root / f"{agent}.jsonl").open("a", encoding="utf-8") as log:
        for line in sys.stdin:
            request = json.loads(line)
            method, params = request["method"], request.get("params", {})
            result = {}
            if method == "initialized":
                continue
            if method == "initialize":
                result = {"userAgent": "pilsner-mcp-actions-fixture"}
            elif method in ("thread/start", "thread/resume"):
                if method == "thread/resume":
                    assert params["threadId"] == thread
                launch = {"method": method, "pid": pid}
                if mode is not None:
                    launch["mode"] = mode
                print(json.dumps(launch), file=log, flush=True)
                result = {"thread": {"id": thread}}
            elif method == "turn/start":
                prompt = params["input"][0]["text"]
                active_prompt = prompt
                print(json.dumps({"method": method, "prompt": prompt}), file=log, flush=True)
                emit(id=request["id"], result={"turn": {"id": turn}})
                notify("turn/started", turn={"id": turn})
                notify("item/agentMessage/delta", turnId=turn, delta=f"seen {prompt}")
                if not prompt.startswith(("hold:", "reject: hold:")):
                    notify("turn/completed", turn={"id": turn, "status": "completed"})
                continue
            elif method == "turn/interrupt":
                assert params == {"threadId": thread, "turnId": turn}
                print(json.dumps({"method": method}), file=log, flush=True)
                emit(id=request["id"], result={})
                if active_prompt == "hold: close this runtime":
                    notify("item/agentMessage/delta", turnId=turn, delta="last output before close")
                notify("turn/completed", turn={"id": turn, "status": "interrupted"})
                continue
            elif method == "turn/steer":
                assert params["expectedTurnId"] == turn
                prompt = params["input"][0]["text"]
                print(json.dumps({"method": method, "prompt": prompt}), file=log, flush=True)
                if prompt.startswith("reject:"):
                    emit(id=request["id"], error={"code": -32000, "message": "synthetic rejection"})
                    continue
            else:
                raise AssertionError(method)
            emit(id=request["id"], result=result)


def exercise(binary, root):
    mcp = binary.with_name("pilsner-mcp")
    assert mcp.is_file(), "Build the MCP companion alongside the CLI"
    home = root / "home"
    cwd = root / "workspace"
    home.mkdir(mode=0o700)
    cwd.mkdir()
    codex = {"command": sys.executable, "probe": False,
             "args": ["-B", str(Path(__file__).resolve()), "--provider", str(root)]}
    mode_profile = {
        **codex, "adapter": "codex", "defaultModeId": "write",
        "modes": [{"id": mode, "label": mode.title(), "args": ["--fixture-mode", mode]}
                  for mode in ("write", "review", "audit")],
        "agentModeTransitions": {"write": ["review"]},
    }
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": codex,
            "codex-mode-fixture": mode_profile,
            **{name: {"disabled": True} for name in
               ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }), encoding="utf-8")
    env = {
        "PATH": os.defpath, "HOME": str(root), "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
        "TOKIO_WORKER_THREADS": "2",
    }

    def cli(*args):
        reply = subprocess.run(
            [binary, "--home", home, "--json", *args], env=env, capture_output=True,
            text=True, timeout=45,
        )
        if reply.returncode != 0:
            raise AssertionError((args, reply.stderr, log.read_text() if log.exists() else ""))
        return json.loads(reply.stdout)

    def rpc(method, **args):
        return cli("rpc", method, json.dumps(args))

    def failed_rpc(action, expected, **args):
        reply = subprocess.run(
            [binary, "--home", home, "--json", "rpc", action, json.dumps(args)],
            env=env, text=True, capture_output=True, timeout=30,
        )
        assert reply.returncode != 0 and expected in reply.stderr, (args, reply.stderr)

    def mcp_rpc(method, params, workspace=None, caller=None, version="2025-06-18"):
        requests = [
            {"id": 1, "method": "initialize",
             "params": {"protocolVersion": version, "capabilities": {},
                        "clientInfo": {"name": "actions-fixture", "version": "1"}}},
            {"id": 2, "method": method, "params": params},
        ]
        batch = "".join(json.dumps({"jsonrpc": "2.0", **req}) + "\n" for req in requests)
        reply = subprocess.run(
            [mcp, "--home", home, "--cli", binary]
            + (["--workspace-id", workspace] if workspace else []),
            env={**env, "PILSNER_AGENT_ID": caller} if caller else env,
            input=batch, capture_output=True, text=True, timeout=20,
        )
        assert reply.returncode == 0, reply.stderr
        responses = [json.loads(line) for line in reply.stdout.splitlines()]
        assert [res["id"] for res in responses] == [1, 2], responses
        assert responses[0]["result"]["protocolVersion"] == version
        return responses[1]

    def tool(name, /, *, fail=None, workspace=None, caller=None, version="2025-06-18", **args):
        reply = mcp_rpc("tools/call", {"name": name, "arguments": args}, workspace, caller, version)
        result = reply.get("result", {})
        if fail:
            error = reply.get("error", {}).get("message") or (
                result.get("isError") and result["content"][0]["text"]
            )
            if fail == "host":
                assert result.get("isError") and error.startswith("local Pilsner command failed"), reply
            else:
                assert error and fail in error, (args, reply)
            return
        assert not result.get("isError") and result["content"], (args, reply)
        if version < "2025-06-18":
            assert "structuredContent" not in result, reply
            return json.loads(result["content"][0]["text"])
        return result["structuredContent"]

    def send(agent, prompt, **options):
        return tool("send_agent_prompt", agentId=agent, prompt=prompt, **options)

    def create(workspace, title, provider="codex", **settings):
        return rpc("agent.create", workspaceId=workspace, provider=provider,
                   title=title, **settings)["id"]

    def logs(agent):
        return rpc("agent.logs", id=agent)

    def until(check):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if result := check():
                return result
            time.sleep(0.03)
        raise AssertionError(f"timed out waiting for {check}")

    def saw(agent, kind, text=None):
        return any(row["kind"] == kind and (text is None or text in row["data"].get("text", ""))
                   for row in logs(agent))

    with FixtureHost(binary, home, env) as daemon:
        log = daemon.log
        host = daemon.start()
        first = cli("--key", "actions-first", "workspace", "create", cwd)["id"]
        second = cli("--key", "actions-second", "workspace", "create", cwd)["id"]
        caller = create(first, 'Source & "title"')
        target = create(first, "Target fixture")
        other = create(second, "Other workspace")
        tools = {obj["name"]: obj for obj in mcp_rpc("tools/list", {})["result"]["tools"]}
        for name in ("send_agent_prompt", "cancel_agent", "kill_agent", "archive_agent",
                     "send_prompt", "stop_agent"):
            assert name in tools
        assert tools["send_agent_prompt"]["inputSchema"]["required"] == ["agentId", "prompt"]
        assert tools["kill_agent"]["inputSchema"]["required"] == ["agentId"]
        assert tools["kill_agent"]["outputSchema"]["required"] == ["success"]

        send(other, "cross-workspace", caller=caller, fail="host")
        failed_rpc("mcp.agent.send", "Agent not found", agent=caller,
                   args={"agentId": other, "prompt": "cross-workspace"})
        send(target, "bad launch", caller=caller, workspace=second, fail="host")
        send(target, "fake caller", caller=caller[:16], fail="host")
        send(target, "spoof", sourceAgentId=caller, fail="invalid")
        for bad_mode in (None, "", " review ", "re\x7fview", "x" * 513):
            send(target, "invalid mode", sessionMode=bad_mode, fail="invalid")
        send(target, "notify", notifyOnFinish=True, fail="require a launch agent")
        send(target, "invalid", activeTurnBehavior="bad", fail="invalid")
        send(target, "mode", notifyOnFinish=None, fail="invalid")
        send(target, "   ", fail="invalid")
        send("agt_", "ambiguous", fail="host")
        failed_rpc("mcp.agent.send", "prefix is ambiguous",
                   args={"agentId": "agt_", "prompt": "ambiguous"})
        send(caller, "self", caller=caller, fail="host")
        assert not list(root.glob("agt_*.jsonl")), "rejected tools started a provider"
        assert tool("cancel_agent", agentId=other, version="2025-03-26") == {"success": False}

        first_receipt = send(target[:16].upper(), "hold: initial", workspace=first)
        assert first_receipt["success"]
        assert (first_receipt.get("disposition") == "turn_started"
                or first_receipt.get("deliveryStatus") == "queued"), first_receipt
        until(lambda: saw(target, "text_delta", "seen hold: initial"))
        steered = send(target, "  steer from caller", caller=caller, notifyOnFinish=False)
        assert steered["disposition"] == "steered", steered
        assert steered["status"] == "running"
        provider_log = root / f"{target}.jsonl"
        observed = [json.loads(line) for line in provider_log.read_text().splitlines()]
        assert observed[-1]["method"] == "turn/steer", observed
        prompt = observed[-1]["prompt"]
        assert prompt.startswith("steer from caller\n\n<paseo-message "), prompt
        assert f'source-agent-id="{caller}"' in prompt
        assert 'source-agent-title="Source &amp; &quot;title&quot;"' in prompt
        assert f'message-id="{steered["messageId"]}"' in prompt

        rejected = send(target, "reject: fallback", caller=caller)
        assert rejected["deliveryStatus"] == "queued" and rejected["activeTurnBehavior"] == "queue"
        queued = send(target, "keep in original order", caller=caller)
        assert queued["deliveryStatus"] == "queued" and queued["activeTurnBehavior"] == "queue"
        send(target, "cannot overtake", caller=caller, activeTurnBehavior="interrupt", fail="host")
        assert len({first_receipt["messageId"], steered["messageId"],
                    rejected["messageId"], queued["messageId"]}) == 4
        assert tool("cancel_agent", agentId=target[:16], caller=caller) == {"success": True}
        until(lambda: saw(target, "cancelled"))
        rows = rpc("queue.list", id=target)
        assert [row["id"] for row in rows] == [rejected["messageId"], queued["messageId"]]
        assert all(row["held"] for row in rows), rows

        send(target, "hold: interrupt and archive")
        until(lambda: saw(target, "text_delta", "seen hold: interrupt and archive"))
        interrupted = send(target, "hold: replacement")
        assert interrupted["activeTurnBehavior"] == "interrupt", interrupted
        until(lambda: saw(target, "text_delta", "seen hold: replacement"))
        steering = {"activeTurnBehavior": "steer", "idempotencyKey": "explicit-steer"}
        fallback = send(target, "reject: do not interrupt", **steering)
        assert fallback["activeTurnBehavior"] == "queue" and fallback["status"] == "running", fallback
        assert fallback.get("deliveryStatus") == "queued" and "disposition" not in fallback
        replay = send(target, "reject: do not interrupt", **steering)
        assert replay["messageId"] == fallback["messageId"] and replay["activeTurnBehavior"] == "queue"
        assert replay.get("deliveryStatus") == "queued" and "disposition" not in replay
        observed = [json.loads(line) for line in provider_log.read_text().splitlines()]
        assert observed[-1] == {"method": "turn/steer", "prompt": "reject: do not interrupt"}, observed
        assert observed.count(observed[-1]) == 1
        request = {"activeTurnBehavior": "queue", "idempotencyKey": "preserve-this-prompt"}
        pending = send(target, "preserved on archive", **request)
        assert send(target, "preserved on archive", **request)["messageId"] == pending["messageId"]
        send(target, "different prompt", **request, fail="host")
        send(target, "preserved on archive", idempotencyKey=request["idempotencyKey"],
             activeTurnBehavior="interrupt", fail="host")
        assert tool("archive_agent", agentId=target, workspace=second, fail="host") is None
        assert tool("archive_agent", agentId=target[:16], caller=caller) == {"success": True}
        assert rpc("agent.get", id=target)["archived"]
        assert saw(target, "user_message", "hold: initial")
        send(target, "cannot send to archive", fail="host")
        assert tool("archive_agent", agentId=target) == {"success": True}

        legacy = tool("send_prompt", id=other, prompt="legacy prompt")
        assert legacy["result"]["accepted"] is True
        until(lambda: saw(other, "completed"))
        assert tool("stop_agent", id=other) == {"result": {"stopped": False}}

        closing = create(first, "Close fixture")
        tool("kill_agent", agentId=closing, unknown=True, fail="invalid")
        tool("kill_agent", agentId=closing, caller=caller[:16], fail="host")
        tool("kill_agent", agentId=closing, workspace=second, fail="host")
        assert tool("get_agent_status", agentId=closing)["status"] == "idle"
        assert tool("kill_agent", agentId=closing, version="2025-03-26") == {"success": True}
        assert not (root / f"{closing}.jsonl").exists(), "closing idle agent started a provider"
        assert tool("get_agent_status", agentId=closing)["status"] == "closed"
        send(closing, "hold: close this runtime")
        until(lambda: saw(closing, "text_delta", "seen hold: close this runtime"))
        pending_close = send(closing, "preserved on close", activeTurnBehavior="queue")
        assert not rpc("queue.list", id=closing)[0]["held"]
        close_log = root / f"{closing}.jsonl"
        initial_process = json.loads(close_log.read_text().splitlines()[0])
        assert initial_process["method"] == "thread/start", initial_process
        assert tool("kill_agent", agentId=closing[:16].upper(), caller=caller) == {"success": True}
        try:
            os.kill(initial_process["pid"], 0)
        except ProcessLookupError:
            pass
        else:
            raise AssertionError("kill_agent returned before its provider process exited")
        state = rpc("agent.get", id=closing)
        assert state["status"] == "closed" and not state["archived"], state
        assert state["sessionId"] == f"thread-{closing}", state
        assert saw(closing, "text_delta", "last output before close")
        assert saw(closing, "cancelled")
        rows = rpc("queue.list", id=closing)
        assert len(rows) == 1 and rows[0]["id"] == pending_close["messageId"] and rows[0]["held"], rows
        assert not saw(closing, "user_message", "preserved on close")

        send(closing, "explicit prompt after close")
        until(lambda: saw(closing, "text_delta", "seen explicit prompt after close"))
        until(lambda: saw(closing, "completed"))
        processes = [json.loads(line) for line in close_log.read_text().splitlines()
                     if '"pid"' in line]
        assert [item["method"] for item in processes] == ["thread/start", "thread/resume"], processes
        assert processes[0]["pid"] != processes[1]["pid"], processes
        assert tool("kill_agent", agentId=closing) == {"success": True}
        assert tool("kill_agent", agentId=closing) == {"success": True}

        mode_target = create(first, "Operator mode delivery", provider="codex-mode-fixture",
                             modeId="write")
        mode_log = root / f"{mode_target}.jsonl"

        def mode_launches():
            return [entry for line in mode_log.read_text().splitlines()
                    if (entry := json.loads(line)).get("mode")]

        send(mode_target, "unknown mode", sessionMode="missing", workspace=first, fail="host")
        send(mode_target, "undeclared transition", sessionMode="audit", caller=caller, fail="host")
        assert rpc("agent.get", id=mode_target)["modeId"] == "write"
        assert not mode_log.exists(), "a rejected mode request launched a provider"

        approved = create(first, "Approved peer transition", provider="codex-mode-fixture",
                          modeId="write")
        send(approved, "approved transition", sessionMode="review", caller=caller,
             notifyOnFinish=False)
        until(lambda: saw(approved, "completed"))
        assert rpc("agent.get", id=approved)["modeId"] == "review"

        mode_request = {"workspace": first, "idempotencyKey": "prompt-with-mode"}
        changed = send(mode_target, "hold: operator mode", sessionMode="review", **mode_request)
        until(lambda: saw(mode_target, "text_delta", "seen hold: operator mode"))
        assert rpc("agent.get", id=mode_target)["modeId"] == "review"
        assert [(item["method"], item["mode"]) for item in mode_launches()] == [
            ("thread/start", "review"),
        ]
        replay = send(mode_target, "hold: operator mode", sessionMode="review", **mode_request)
        assert replay["messageId"] == changed["messageId"]
        send(mode_target, "hold: operator mode", sessionMode="audit", **mode_request, fail="host")
        assert rpc("agent.get", id=mode_target)["modeId"] == "review"
        assert len(mode_launches()) == 1

        queued_mode = send(mode_target, "mode after promotion", sessionMode="audit",
                           activeTurnBehavior="queue", workspace=first)
        assert queued_mode["deliveryStatus"] == "queued"
        assert rpc("agent.get", id=mode_target)["modeId"] == "review"
        assert not saw(mode_target, "user_message", "mode after promotion")
        assert tool("cancel_agent", agentId=mode_target) == {"success": True}
        until(lambda: saw(mode_target, "cancelled"))
        assert [row["id"] for row in rpc("queue.list", id=mode_target) if row["held"]] == [
            queued_mode["messageId"],
        ]

        restarted = daemon.restart()
        assert restarted["serverId"] == host["serverId"]
        assert rpc("agent.get", id=mode_target)["modeId"] == "review"
        assert len(mode_launches()) == 1
        rpc("queue.promote", id=mode_target, messageId=queued_mode["messageId"])
        until(lambda: saw(mode_target, "text_delta", "seen mode after promotion"))
        until(lambda: saw(mode_target, "completed"))
        assert rpc("agent.get", id=mode_target)["modeId"] == "audit"
        assert [(item["method"], item["mode"]) for item in mode_launches()] == [
            ("thread/start", "review"), ("thread/resume", "audit"),
        ]
        send(mode_target, "persisted mode without override")
        until(lambda: saw(mode_target, "text_delta", "seen persisted mode without override"))
        assert mode_launches()[-1]["mode"] == "audit"

        assert tool("get_agent_status", agentId=closing)["status"] == "closed"
        assert saw(closing, "text_delta", "last output before close")
        rows = rpc("queue.list", id=closing)
        assert len(rows) == 1 and rows[0]["id"] == pending_close["messageId"] and rows[0]["held"], rows
        send(closing, "explicit prompt after restart")
        until(lambda: saw(closing, "text_delta", "seen explicit prompt after restart"))
        assert not saw(closing, "user_message", "preserved on close")
        assert rpc("agent.get", id=target)["archived"]
        assert rpc("agent.restore", id=target)["archived"] is False
        assert send(target, "preserved on archive", **request)["messageId"] == pending["messageId"]
        rows = rpc("queue.list", id=target)
        assert all(row["held"] for row in rows), rows
        assert [row["id"] for row in rows] == [
            rejected["messageId"], queued["messageId"], fallback["messageId"], pending["messageId"],
        ]
        assert not saw(target, "user_message", "preserved on archive")
        rpc("queue.promote", id=target, messageId=pending["messageId"])
        until(lambda: saw(target, "text_delta", "seen preserved on archive"))
        assert not saw(target, "user_message", "keep in original order")


if __name__ == "__main__":
    if sys.argv[1] == "--provider":
        args = sys.argv[3:]
        assert args == ["app-server"] or (len(args) == 3 and args[0] == "--fixture-mode"
                                           and args[1] in ("write", "review", "audit")
                                           and args[2] == "app-server"), args
        provider(Path(sys.argv[2]), args[1] if len(args) == 3 else None)
    else:
        with tempfile.TemporaryDirectory(prefix="pilsner-mcp-actions-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
        print("PASS MCP agent actions: scoped delivery, durable modes, steering, cancellation, close and archive")
