#!/usr/bin/env python3
"""Capture structured Codex and Mock timeline frames from a loopback Rust host."""
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from timeline_notifications_journey import Peer

THREAD = "structured-fixture-thread"
TURN = "structured-fixture-turn"
SECRET = "synthetic-private-raw-result"


def provider():
    def emit(**fields):
        print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

    def notify(method, **values):
        emit(method=method, params={"threadId": THREAD, "turnId": TURN, **values})

    def tool(identity, kind, **data):
        notify("item/started", item={"id": identity, "type": kind, **data, "status": "inProgress"})
        notify("item/completed", item={"id": identity, "type": kind, **data,
                                      "status": data.get("status", "completed")})

    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        if method == "initialize":
            emit(id=request["id"], result={"userAgent": "codex/0.159.0"})
        elif method == "initialized":
            continue
        elif method in ("thread/start", "thread/resume"):
            emit(id=request["id"], result={"thread": {"id": THREAD}})
        elif method == "turn/start":
            emit(id=request["id"], result={"turn": {"id": TURN}})
            notify("turn/started", turn={"id": TURN})
            notify("item/started", item={"id": "private-compaction-a", "type": "contextCompaction"})
            notify("thread/compacted")
            notify("item/completed", item={"id": "private-compaction-a", "type": "contextCompaction"})
            notify("item/started", item={"id": "private-compaction-b", "type": "contextCompaction"})
            emit(method="thread/compacted", params={"threadId": THREAD, "turnId": "stale-turn"})
            notify("turn/plan/updated", plan=[
                {"step": "Read fixture", "status": "completed"},
                {"step": "Compare versions", "status": "inProgress"},
                {"step": "Inspect capture", "status": "pending"},
            ])
            tool("shell-private-id", "commandExecution", command="printf test", exitCode=7,
                 status="failed", aggregatedOutput=SECRET, error={"raw": SECRET})
            tool("edit-private-id", "fileChange", changes=[{"path": "notes.txt", "kind": {"type": "update"},
                                                             "diff": SECRET}])
            tool("write-private-id", "fileChange", changes=[{"path": "new.txt", "kind": {"type": "add"}}])
            tool("search-private-id", "webSearch", query="documentation", status="canceled")
            tool("mcp-private-id", "mcpToolCall", tool="ref", arguments={"value": SECRET}, result=SECRET)
            notify("item/completed", item={"id": "plan-private-id", "type": "plan", "text": "## Fixture plan"})
            tool("spawn-private-id", "collabAgentToolCall", tool="spawnAgent",
                 receiverThreadIds=["private-child-id"], prompt=SECRET)
            emit(method="item/completed", params={"threadId": THREAD, "turnId": "stale-turn",
                 "item": {"id": "stale", "type": "plan", "text": SECRET}})
            emit(method="item/completed", params={"threadId": "private-child-id", "turnId": "other",
                 "item": {"id": "foreign", "type": "plan", "text": SECRET}})
            notify("item/agentMessage/delta", itemId="reply", delta="Structured turn complete")
            notify("turn/completed", turn={"id": TURN, "status": "completed"})
        else:
            raise AssertionError(method)


def acp_provider():
    session = "acp-fixture-session"
    models = {"currentModelId": "fixture-acp",
              "availableModels": [{"modelId": "fixture-acp", "name": "Fixture"}]}

    def emit(**values):
        print(json.dumps({"jsonrpc": "2.0", **values}), flush=True)

    def update(update_kind, session_id=session, **fields):
        emit(method="session/update", params={"sessionId": session_id,
             "update": {"sessionUpdate": update_kind, **fields}})

    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        if method == "initialize":
            emit(id=request["id"], result={"protocolVersion": 1, "agentCapabilities": {"loadSession": True}})
        elif method == "session/new":
            emit(id=request["id"], result={"sessionId": session, "models": models})
        elif method == "session/load":
            assert request["params"]["sessionId"] == session
            update("usage_update", used=999, size=999, cost={"currency": "USD", "amount": 99})
            emit(id=request["id"], result={"models": models})
        elif method == "session/prompt":
            prompt = request["params"]["prompt"][0]["text"]
            if prompt == "Resume ACP usage fixture":
                update("usage_update", used=4000, size=16000, cost={"currency": "EUR", "amount": 2})
                update("agent_message_chunk", content={"type": "text", "text": "ACP resume complete"})
                emit(id=request["id"], result={"stopReason": "end_turn"})
                continue
            update("usage_update", used=32000, size=128000, cost={"currency": "USD", "amount": 0.08})
            update("usage_update", used=32000, size=128000, cost={"currency": "USD", "amount": 0.08})
            update("usage_update", session_id="foreign", used=1, size=10, cost={"currency": "USD", "amount": 99})
            update("usage_update", session_id=None, used=1, size=10)
            update("usage_update", used=-1, size=128000)
            update("usage_update", used=1, size=0)
            update("usage_update", used=2**53, size=128000)
            update("usage_update", used=64000)
            update("usage_update", cost={"currency": "USD", "amount": 0.12})
            update("usage_update", used=15000, cost={"currency": "USD", "amount": 0.08})
            update("plan", entries=[{"content": "Inspect source", "priority": "high",
                                     "status": "in_progress"}])
            update("tool_call", toolCallId="acp-read", kind="read", title="Read project",
                   locations=[{"path": "source.txt"}], status="in_progress")
            update("tool_call_update", toolCallId="acp-read", status="completed",
                   rawOutput={"private": SECRET})
            update("tool_call", toolCallId="acp-fetch", kind="fetch", title="Fetch reference",
                   rawInput={"url": "https://example.invalid/reference"}, status="pending")
            update("tool_call_update", toolCallId="acp-fetch", status="failed")
            update("tool_call", toolCallId="acp-generic", kind="other", title="Generic tool",
                   rawInput={"private": SECRET}, status="completed")
            update("agent_message_chunk", content={"type": "text", "text": "ACP turn complete"})
            emit(id=request["id"], result={"stopReason": "end_turn"})
        else:
            raise AssertionError(method)


class CapturePeer(Peer):
    capture_outbound = {"agent_stream", "agent_update", "fetch_agent_timeline_response", "assistant_chunk"}

    def _send_json(self, frame):
        if frame["type"] == "hello" and not self.caps["timeline_notifications"]:
            self.caps["owned_subscriptions"] = False
        super()._send_json(frame)


def exercise(binary, root):
    home, cwd = root / "home", root / "project"
    home.mkdir(mode=0o700)
    cwd.mkdir()
    providers = {name: {"disabled": True, "probe": False}
                 for name in ("claude", "copilot", "opencode", "pi", "omp")}
    providers.update({
        "codex": {"command": sys.executable, "probe": False,
                  "args": ["-B", str(Path(__file__).resolve()), "--provider"],
                  "models": [{"id": "structured-fixture", "label": "Fixture", "isDefault": True}]},
        "mock": {"disabled": False},
        "structured-acp": {"adapter": "acp", "command": sys.executable, "probe": False,
                           "args": ["-B", str(Path(__file__).resolve()), "--acp"],
                           "models": [{"id": "fixture-acp", "label": "Fixture", "isDefault": True}]},

    })
    (home / "config.json").write_text(json.dumps({"listen": "127.0.0.1:0", "providers": providers}))
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}

    def cli(*parts):
        result = subprocess.run([binary, "--home", home, "--json", *parts], env=env, cwd=cwd,
                                text=True, capture_output=True, timeout=40)
        assert result.returncode == 0, (parts, result.stderr)
        return json.loads(result.stdout)

    def subscribe(peer, agent):
        return peer.request("agent.timeline.set_subscription.request",
                            "agent.timeline.set_subscription.response", agentIds=[agent])

    def usage_events(agent):
        db = sqlite3.connect(f"{(home / 'data/pilsner.db').as_uri()}?mode=ro", uri=True)
        try:
            return [json.loads(data)["usage"] for (data,) in db.execute(
                "SELECT data FROM timeline WHERE agent_id=? AND kind='usage_updated' ORDER BY seq", (agent,))]
        finally:
            db.close()

    capture = {}
    with FixtureHost(binary, home, env) as daemon:
        listen = daemon.start()["listen"]
        token = (home / "runtime/local-credential").read_text().strip()
        ws = cli("workspace", "create", cwd)["id"]
        for name, model in (("codex", "structured-fixture"), ("mock", "tool-overview-stream"),
                            ("structured-acp", "fixture-acp")):
            agent = cli("rpc", "agent.create", json.dumps({
                "workspaceId": ws, "provider": name, "model": model,
            }))["id"]
            with CapturePeer(listen, token, uuid4().hex, True) as peer, \
                    CapturePeer(listen, token, uuid4().hex, False) as legacy, \
                    CapturePeer(listen, token, uuid4().hex, True) as observer:
                subscribe(peer, agent)
                subscribe(legacy, agent)
                peer.capture.clear()
                legacy.capture.clear()
                cli("send", agent, "--no-wait", "Run structured timeline fixture")
                for viewer in (peer, legacy):
                    for _ in range(60):
                        body = viewer.receive("agent_stream", timeout=20)
                        assert body["agentId"] == agent
                        assert body["event"]["type"] != "turn_failed", (name, body["event"])
                        if body["event"]["type"] == "turn_completed":
                            assert body["event"]["metrics"] == [{"label": "Model", "value": model}]
                            break
                    else:
                        raise AssertionError("missing completed turn")
                cli("wait", agent, "--timeout", "20s")
                legacy.request("ping", "pong")
                observer_id = uuid4().hex
                observer.send("ping", requestId=observer_id)
                observer.receive("pong", observer_id, timeout=10,
                                 reject_unexpected=("agent_stream", "agent_update", "assistant_chunk"))
                peer.history("canonical", agent)
                peer.history("projected", agent, "projected", wholeTurns=True)
                peer.history("private-log", agent, logActivity=True)
                for projection in ("canonical", "projected"):
                    rows = peer.shots[projection]["message"]["payload"]["entries"]
                    stamped = [row for row in rows if row.get("turnMetrics")]
                    replies = [row for row in rows if row["item"]["type"] == "assistant_message"]
                    assert stamped == [replies[-1] if replies else rows[-1]], (name, projection)
                    assert stamped[0]["turnMetrics"] == [{"label": "Model", "value": model}]
                assert all("turnMetrics" not in row for row in
                           peer.shots["private-log"]["message"]["payload"]["entries"])
                all_frames = [frame for _, frame in peer.capture + legacy.capture]
                assert all(frame["message"]["type"] != "assistant_chunk" for frame in all_frames)
                assert all(secret not in json.dumps(all_frames) for secret in (
                    SECRET, token, "shell-private-id", "private-child-id", "private-compaction-",
                ))
                capture[name] = {
                    "agent": agent,
                    "live": [frame for _, frame in peer.capture if frame["message"]["type"] == "agent_stream"],
                    "status": [frame for _, frame in legacy.capture if frame["message"]["type"] == "agent_update"],
                    "canonical": peer.shots["canonical"],
                    "projected": peer.shots["projected"],
                }
        structured = capture["structured-acp"]
        agent = structured["agent"]
        original = usage_events(agent)
        assert original == [
            {"contextWindowUsedTokens": 32000, "contextWindowMaxTokens": 128000, "totalCostUsd": 0.08},
            {"contextWindowUsedTokens": 64000, "contextWindowMaxTokens": 128000, "totalCostUsd": 0.08},
            {"contextWindowUsedTokens": 64000, "contextWindowMaxTokens": 128000, "totalCostUsd": 0.12},
            {"contextWindowUsedTokens": 15000, "contextWindowMaxTokens": 128000, "totalCostUsd": 0.12},
        ], original
        assert structured["status"][-1]["message"]["payload"]["agent"]["lastUsage"] == original[-1]
        listen = daemon.restart()["listen"]
        token = (home / "runtime/local-credential").read_text().strip()
        with CapturePeer(listen, token, uuid4().hex, True) as peer:
            def snapshot_usage():
                return peer.request("fetch_agent_request", "fetch_agent_response", agentId=agent)["agent"]["lastUsage"]

            assert snapshot_usage() == original[-1]
            subscribe(peer, agent)
            peer.capture.clear()
            cli("send", agent, "--no-wait", "Resume ACP usage fixture")
            for _ in range(30):
                body = peer.receive("agent_stream", timeout=15)
                assert body["event"]["type"] != "turn_failed", body
                if body["event"]["type"] == "turn_completed":
                    break
            else:
                raise AssertionError("ACP resume did not complete")
            resumed = usage_events(agent)[len(original):]
            assert resumed == [{"contextWindowUsedTokens": 4000, "contextWindowMaxTokens": 16000}], resumed
            assert snapshot_usage() == resumed[-1]
        print("PASS: scoped ACP usage events, partial updates, cumulative costs and reconnect", flush=True)
    return capture


if __name__ == "__main__":
    if sys.argv[1:] == ["--provider", "app-server"]:
        provider()
    elif sys.argv[1:] == ["--acp"]:
        acp_provider()
    else:
        assert len(sys.argv) in (2, 3), "Usage: structured_timeline_journey.py PILSNER [CAPTURE_JSON]"
        with tempfile.TemporaryDirectory(prefix="wire-structured-") as temp:
            capture = exercise(Path(sys.argv[1]).resolve(strict=True), Path(temp))
        if len(sys.argv) == 3:
            with Path(sys.argv[2]).open("x", encoding="utf-8") as output:
                json.dump(capture, output)
        print("PASS: captured structured provider timeline and scoped live status from Rust")
