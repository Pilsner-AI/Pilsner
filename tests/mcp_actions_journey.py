#!/usr/bin/env python3
"""Exercise agent actions over MCP stdio with a synthetic Codex app server."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def provider(root):
    agent = os.environ["PILSNER_AGENT_ID"]
    thread, turn = f"thread-{agent}", f"turn-{os.getpid()}"

    def emit(**value):
        print(json.dumps({"jsonrpc": "2.0", **value}), flush=True)

    def notify(method, **params):
        emit(method=method, params={"threadId": thread, **params})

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
                result = {"thread": {"id": thread}}
            elif method == "turn/start":
                prompt = params["input"][0]["text"]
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
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": sys.executable, "probe": False,
                      "args": ["-B", str(Path(__file__).resolve()), "--provider", str(root)]},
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

    def create(workspace, title):
        return rpc("agent.create", workspaceId=workspace, provider="codex", title=title)["id"]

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

    log = root / "daemon.log"
    process = None

    def start():
        nonlocal process
        with log.open("a", encoding="utf-8") as output:
            process = subprocess.Popen(
                [binary, "--home", home, "daemon", "run"], env={**env, "RUST_LOG": "info"},
                stdin=subprocess.DEVNULL, stdout=output, stderr=output,
            )
        endpoint = home / "runtime/endpoint.json"
        deadline = time.monotonic() + 45
        while time.monotonic() < deadline:
            assert process.poll() is None, log.read_text()
            if endpoint.exists():
                record = json.loads(endpoint.read_text())
                if record["pid"] == process.pid:
                    return record
            time.sleep(0.03)
        raise AssertionError(f"daemon failed to start: {log.read_text()}")

    def stop():
        nonlocal process
        cli("daemon", "stop")
        assert process.wait(timeout=20) == 0, log.read_text()
        process = None

    try:
        host = start()
        first = cli("--key", "actions-first", "workspace", "create", cwd)["id"]
        second = cli("--key", "actions-second", "workspace", "create", cwd)["id"]
        caller = create(first, 'Source & "title"')
        target = create(first, "Target fixture")
        other = create(second, "Other workspace")
        tools = {obj["name"]: obj for obj in mcp_rpc("tools/list", {})["result"]["tools"]}
        for name in ("send_agent_prompt", "cancel_agent", "archive_agent", "send_prompt", "stop_agent"):
            assert name in tools
        assert tools["send_agent_prompt"]["inputSchema"]["required"] == ["agentId", "prompt"]

        send(other, "cross-workspace", caller=caller, fail="host")
        failed_rpc("mcp.agent.send", "Agent not found", agent=caller,
                   args={"agentId": other, "prompt": "cross-workspace"})
        send(target, "bad launch", caller=caller, workspace=second, fail="host")
        send(target, "fake caller", caller=caller[:16], fail="host")
        send(target, "spoof", sourceAgentId=caller, fail="invalid")
        send(target, "mode", sessionMode="plan", fail="unsupported")
        send(target, "notify", notifyOnFinish=True, fail="unsupported")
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

        stop()
        restarted = start()
        assert restarted["serverId"] == host["serverId"]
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
    finally:
        if process is not None:
            if process.poll() is None and (home / "runtime/endpoint.json").exists():
                try:
                    stop()
                finally:
                    if process is not None:
                        process.kill()
                        process.wait(timeout=5)
            elif process.poll() is None:
                process.kill()
                process.wait(timeout=5)


if __name__ == "__main__":
    if sys.argv[1] == "--provider":
        assert sys.argv[3:] == ["app-server"]
        provider(Path(sys.argv[2]))
    else:
        with tempfile.TemporaryDirectory(prefix="pilsner-mcp-actions-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
        print("PASS MCP agent actions: scoped delivery, steering, cancellation, durable archive")
