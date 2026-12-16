#!/usr/bin/env python3
"""Exercise native MSP through an isolated host, an installed shim and the real CLI."""
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

FINGERPRINT = "sha256:e0e163db6ccf00dbe68402ce55d6319b3edc33c421f31e9583b587b2de8a118f"
MODEL = "fixture/muse"
SESSION = "fixture-session"


def peer():
    root = Path(os.environ["HOME"])
    assert Path.cwd() == root / "checkout"
    assert sys.argv[2:] == ["serve", "--sandbox-network", "proxy-only"]

    def record(method, **fields):
        with (root / "journal").open("a", encoding="utf-8") as stream:
            print(json.dumps({"method": method, **fields}), file=stream)

    def read():
        message = json.loads(sys.stdin.readline())
        assert message["jsonrpc"] == "2.0"
        return message

    def send(**frame):
        print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)

    def reply(request, **result):
        send(id=request["id"], result=result)

    def notify(method, **fields):
        send(method=method, params={"sessionId": SESSION, **fields})

    init = read()
    assert init["method"] == "initialize"
    record("initialize")
    reply(init, schema={"fingerprint": FINGERPRINT})
    assert read() == {"jsonrpc": "2.0", "method": "initialized", "params": {}}
    request = read()
    method, params = request["method"], request["params"]
    record(method)
    if method == "model/list":
        assert "PILSNER_AGENT_ID" not in os.environ
        reply(request, models=[{"modelId": MODEL, "providerId": "fixture", "displayLabel": "Muse fixture",
                                "isDefault": True, "contextLimit": 64000, "variants": ["low", "high"],
                                "defaultReasoningEffort": "low"}])
        assert sys.stdin.readline() == ""
        return
    assert os.environ["PILSNER_AGENT_ID"]
    assert params["commandId"] and params["config"] == {"mcpServers": {}}
    if method == "session/start":
        assert params["modelId"] == MODEL and params["workspaceRoot"] == str(Path.cwd())
        assert params["approvalMode"] == "denyUnmatched"
        turn = "first"
    else:
        assert method == "session/resume" and params["sessionId"] == SESSION
        turn = "next"
    notify("item/completed", item={"itemId": "past", "kind": "agentMessage", "revision": 2,
                                  "turnId": "historic", "text": "MUST NOT REPLAY"})
    invalid = (root / "invalid").exists()
    reply(request, session={"sessionId": SESSION, "modelId": MODEL, "providerId": "fixture",
                            "workspaceRoot": str(Path.cwd()), "status": "idle", "activeTurnId": None,
                            "approvalMode": {"mode": "denyUnmatched"}},
          viewCursor="" if invalid else "cursor", pendingRequests=[])
    if invalid:
        if sys.stdin.readline():
            record("unexpected-prompt")
        return
    request = read()
    params = request["params"]
    assert request["method"] == "turn/start" and params["sessionId"] == SESSION
    assert params["ifBusy"] == "queue" and params["reasoningEffort"] == "high"
    assert params["input"] == [{"type": "text", "text": turn}] and params["displayText"] == turn
    record("turn/start", text=turn, command=params["commandId"])
    reply(request, commandId=params["commandId"], turnId=turn, status="accepted", disposition="started")
    notify("turn/started", commandId=params["commandId"], turnId=turn)
    notify("session/contextUsage", usedTokens=12, windowTokens=64000)
    notify("session/tokenUsage", turnId=turn, promptTokens=9, totalTokens=11,
           usage={"outputTokens": 2}, cumulative={"promptTokens": 41, "outputTokens": 7,
           "cacheReadTokens": 24, "cost": {"partial": False, "usd": 0.25}})
    tool = {"itemId": "reader", "turnId": turn, "kind": "toolCall", "tool": "Read",
            "callId": "native-" + turn, "args": "PRIVATE-ARGS", "visibleOutput": "PRIVATE-RESULT"}
    notify("item/started", item={**tool, "revision": 1, "status": "inProgress"})
    notify("item/completed", item={**tool, "revision": 2, "status": "failed" if turn == "next" else "completed",
                                  "failureReason": "PRIVATE-DETAIL"})
    item = {"itemId": "answer", "kind": "agentMessage", "revision": 1, "turnId": turn}
    notify("item/started", item=item)
    notify("item/delta", itemId="answer", field="text", delta="reply:")
    notify("item/completed", item={**item, "revision": 2, "text": "reply:" + turn})
    notify("turn/completed", turnId=turn, terminal="completed")


def exercise(binary, root):
    home, cwd = root / "home", root / "checkout"
    for path in (home, cwd):
        path.mkdir(mode=0o700)
    wrapper = root / "muse"
    launch = shlex.join([sys.executable, "-B", str(Path(__file__).resolve()), "--peer"])
    wrapper.write_text(f'#!/bin/sh\nexec {launch} "$@"\n')
    wrapper.chmod(0o700)
    env = {"HOME": str(root), "PATH": str(root) + os.pathsep + os.defpath, "LANG": "C.UTF-8",
           "TMPDIR": str(root), "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
           "TOKIO_WORKER_THREADS": "2"}
    profiles = {name: {"disabled": True} for name in ("codex", "claude", "pi", "omp", "copilot", "opencode")}
    settings = home / "config.json"

    def configure():
        settings.write_text(json.dumps({"listen": "127.0.0.1:0", "providers": profiles}))
        settings.chmod(0o600)

    def cli(*args, fail=False):
        proc = subprocess.run([binary, "--home", home, "--json", *args], cwd=cwd, env=env,
                              capture_output=True, text=True, timeout=60)
        assert "fixture-private-" not in proc.stdout + proc.stderr
        assert (proc.returncode != 0) == fail, (args, proc.stdout, proc.stderr)
        if fail:
            return proc.stderr
        return json.loads(proc.stdout)

    def calls():
        path = root / "journal"
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    configure()
    with FixtureHost(binary, home, env) as host:
        before = host.start()
        wid = cli("workspace", "create", cwd)["id"]
        default = cli("provider", "refresh", "--workspace", wid)
        assert not any(row["provider"] == "muse" for row in default["providers"]) and not calls()
        profiles["muse"] = {"defaultModeId": "denyUnmatched", "probe": True}
        configure()
        assert cli("daemon", "reload")["reloaded"]
        assert not calls()
        catalog = cli("provider", "refresh", "--workspace", wid, "muse")
        muse = next(row for row in catalog["providers"] if row["provider"] == "muse")
        assert muse["status"] == "ready" and not muse.get("error"), muse
        assert muse["defaultModeId"] == "denyUnmatched"
        assert [m["id"] for m in muse["modes"]] == ["onRequest", "promptUnmatched", "denyUnmatched"]
        model, = muse["models"]
        assert model["id"] == MODEL and model["defaultThinkingOptionId"] == "low"
        assert [x["id"] for x in model["thinkingOptions"]] == ["low", "high"]
        assert [row["method"] for row in calls()] == ["initialize", "model/list"]

        opts = ("--workspace", wid, "--provider", "muse", "--model", MODEL, "--thinking", "high")
        create = ("--key", "fixture-first", "run", *opts, "first")
        agent = cli(*create)
        assert agent["status"] == "idle" and agent["sessionId"] == SESSION, agent
        aid = agent["id"]
        endpoint = host.restart()
        assert endpoint["serverId"] == before["serverId"]
        assert cli(*create)["id"] == aid
        assert cli("agent", "inspect", aid)["thinkingOptionId"] == "high"
        cli("send", aid, "next")
        resumed = cli("wait", aid, "--timeout", "30s")
        assert resumed["status"] == "idle" and resumed["sessionId"] == SESSION, resumed
        history = cli("logs", aid)
        assert "".join(e["data"]["text"] for e in history if e["kind"] == "text_delta") == "reply:firstreply:next"
        assert len([e for e in history if e["kind"] == "user_message"]) == 2
        assert "MUST NOT REPLAY" not in json.dumps(history)
        assert "PRIVATE-" not in json.dumps(history)
        token = (home / "runtime/local-credential").read_text().strip()
        with Wire(endpoint["listen"], token, "muse-activity") as wire:
            wire.send("fetch_agent_timeline_request", requestId="history", agentId=aid,
                      projection="canonical", direction="tail", limit=80)
            page = wire.receive("fetch_agent_timeline_response", "history")
        assert page["error"] is None and "PRIVATE-" not in json.dumps(page)
        assert page["agent"]["lastUsage"] == {
            "inputTokens": 41, "cachedInputTokens": 24, "outputTokens": 7, "totalCostUsd": 0.25,
            "contextWindowUsedTokens": 12, "contextWindowMaxTokens": 64000,
        }, page["agent"].get("lastUsage")
        tools = [e["item"] for e in page["entries"] if e["item"]["type"] == "tool_call"]
        assert [t["status"] for t in tools] == ["running", "completed", "running", "failed"], tools
        assert tools[0]["callId"] == tools[1]["callId"] != tools[2]["callId"] == tools[3]["callId"]
        assert all(t["name"] == "Read" and "native-" not in t["callId"] for t in tools)
        assert tools[-1]["error"] and all(t["error"] is None for t in tools[:-1])

        (root / "invalid").touch()
        rejected = cli("run", "--no-wait", *opts, "must not submit")
        failed = cli("wait", rejected["id"], "--timeout", "30s")
        assert failed["status"] == "error" and not failed.get("sessionId"), failed
        records = calls()
        assert [r["method"] for r in records] == [
            "initialize", "model/list", "initialize", "session/start", "turn/start",
            "initialize", "session/resume", "turn/start", "initialize", "session/start",
        ], records
        turns = [r for r in records if r["method"] == "turn/start"]
        assert [r["text"] for r in turns] == ["first", "next"] and turns[0]["command"] != turns[1]["command"]
        exercise_approvals(cli, endpoint, token, profiles, configure, wid, aid)
    print("PASS: Muse opt-in, native catalog, mode and effort, durable resume, replay and invalid cursor")


def exercise_approvals(cli, endpoint, token, profiles, configure, wid, other_agent):
    fixture = Path(__file__).resolve().parents[1] / "crates/providers/tests/muse_permissions.py"
    for case in ("stages", "reject"):
        profiles[case] = {"adapter": "muse", "command": sys.executable, "args": ["-B", str(fixture)],
                          "env": {"MUSE_PERMIT_FIXTURE": case}}
    configure()
    assert cli("daemon", "reload")["reloaded"]

    def pending(agent, previous=None):
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            rows = cli("permission", "list", agent)
            if len(rows) == 1 and rows[0]["id"] != previous:
                assert set(rows[0]["choices"]) == {"allow_once", "deny", "cancel"}
                return rows[0]["id"]
            time.sleep(.05)
        raise AssertionError("Muse did not present the active approval stage")

    def start(provider):
        return cli("run", "--no-wait", "--workspace", wid, "--provider", provider, "ask")["id"]

    agent = start("stages")
    first = pending(agent)
    with Wire(endpoint["listen"], token, "muse-permissions") as wire:
        wire.send("fetch_agent_timeline_request", requestId="pending", agentId=agent,
                  projection="canonical", direction="tail", limit=15)
        page = wire.receive("fetch_agent_timeline_response", "pending")
        request, = page["agent"]["pendingPermissions"]
        assert request["id"] == first and "fixture_tool" in request["description"]
        assert "fixture-private-" not in json.dumps(page)
    resolve = ("permission", "resolve")
    cli(*resolve, other_agent, first, "allow-once", fail=True)
    assert cli(*resolve, agent, first, "allow-once")["resolved"]
    second = pending(agent, first)
    cli(*resolve, agent, first, "allow-once", fail=True)
    assert cli(*resolve, agent, second, "deny")["resolved"]
    assert cli("wait", agent, "--timeout", "30s")["status"] == "idle"
    assert not cli("permission", "list", agent)
    assert "fixture_tool" not in json.dumps(cli("logs", agent))

    rejected = start("reject")
    cli(*resolve, rejected, pending(rejected), "allow-once", fail=True)
    assert cli("wait", rejected, "--timeout", "30s")["status"] == "error"
    assert not cli("permission", "list", rejected)
    print("PASS: Muse live approvals, stage rollover, wrong-agent and stale decisions, provider rejection")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--peer"]:
        peer()
    elif len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="pilsner-msp-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
