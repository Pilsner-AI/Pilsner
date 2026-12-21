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
from uuid import uuid4

from daemon_password_journey import PasswordWire
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

FINGERPRINT = "sha256:e0e163db6ccf00dbe68402ce55d6319b3edc33c421f31e9583b587b2de8a118f"
MODEL = "fixture/muse"
SESSION = "fixture-session"
QUESTION = "Which fixture color?"
ANSWERS = {"answers": {"Color": "Blue", "Note": "PRIVATE-USER-ANSWER"}}
REFUSAL = "PRIVATE-USER-REFUSAL"


def redacted(value):
    text = json.dumps(value)
    leaked = [secret for secret in (QUESTION, "Any note?", "PRIVATE-", "msp-private-dialog", "native-color", "native-note") if secret in text]
    assert not leaked, leaked


def summary(turn):
    return f"Public summary: {turn}\nChecked."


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
    if turn == "next":
        turn = params["displayText"]
        assert turn in ("next", "question-answer", "question-decline")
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
    if turn == "first":
        notify("item/started", item={**tool, "itemId": "PRIVATE-NATIVE-ITEM",
                                   "callId": "PRIVATE-NATIVE-CALL", "revision": 1, "status": "inProgress",
                                   "tool": "Write"})
        notify("turn/completed", turnId="past", terminal="cancelled")
    thought = {"itemId": "thought", "kind": "reasoning", "revision": 1, "turnId": turn,
               "summary": [""], "text": "PRIVATE-RAW-REASONING"}
    notify("item/started", item=thought)
    notify("item/delta", itemId="thought", field="summary.0", delta=f"Public summary: {turn}")
    notify("item/completed", item={**thought, "revision": 2, "summary": [f"Public summary: {turn}", "Checked."]})
    if turn.startswith("question-"):
        assert init["params"]["capabilities"]["userInputDialogs"] is True
        qid = "msp-private-dialog-" + turn
        fields = {"sessionId": SESSION, "turnId": turn, "userInputId": qid,
                  "itemId": "msp-private-dialog-item", "toolCallId": "msp-private-dialog-call",
                  "toolName": "request_user_input", "questions": [
                      {"id": "native-color", "header": "Color", "question": QUESTION,
                       "options": [{"label": "Blue", "preview": {"content": "PRIVATE-PREVIEW"}}],
                       "selection": {"mode": "single"}},
                      {"id": "native-note", "header": "Note", "question": "Any note?",
                       "options": [], "selection": {"mode": "single"}},
                  ]}
        send(id="presentation", method="userInput/request", params=fields)
        assert read() == {"jsonrpc": "2.0", "id": "presentation", "result": {}}
        notify("userInput/requested", **fields)
        response = read()
        answer = turn == "question-answer"
        method = "userInput/answer" if answer else "userInput/cancel"
        outcome = "answered" if answer else "cancelled"
        assert response["method"] == method
        decision = response["params"]
        assert decision["sessionId"] == SESSION and decision["userInputId"] == qid
        native = [{"questionId": "native-color", "selectedLabel": "Blue"},
                  {"questionId": "native-note", "freeText": ANSWERS["answers"]["Note"]}] if answer else []
        assert decision.get("answers", []) == native
        assert decision.get("reason") == (None if answer else REFUSAL)
        record(method, turn=turn)
        notify("userInput/settled", userInputId=qid, outcome=outcome, answers=native,
               decidedByCommandId=decision["commandId"])
        reply(response, status="accepted", commandId=decision["commandId"], userInputId=qid)
        notify("userInput/requested", **fields)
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
    password = "muse-inspection-fixture-" + uuid4().hex
    password_file = home / "password"
    password_file.touch(mode=0o600)
    password_file.write_text(password)

    def configure():
        settings.write_text(json.dumps({"listen": "127.0.0.1:0", "providers": profiles,
                                        "passwordFile": str(password_file)}))
        settings.chmod(0o600)

    def cli(*args, fail=False, scope=None, stdin=None):
        proc = subprocess.run([binary, "--home", home, "--json", *args], cwd=cwd,
                              env={**env, **(scope or {})}, input=stdin, capture_output=True,
                              text=True, timeout=60)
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
        assert "".join(e["data"]["text"] for e in history if e["kind"] == "reasoning_delta") == (
            summary("first") + summary("next")
        )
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
        assert reasoning(page) == summary("first") + summary("next")
        tools = [e["item"] for e in page["entries"] if e["item"]["type"] == "tool_call"]
        assert [(t["name"], t["status"]) for t in tools] == [
            ("Read", "running"), ("Read", "completed"), ("Write", "running"), ("Write", "failed"),
            ("Read", "running"), ("Read", "failed"),
        ], tools
        assert len({tools[i]["callId"] for i in (0, 2, 4)}) == 3
        assert all(tools[i]["callId"] == tools[i + 1]["callId"] for i in (0, 2, 4))
        assert all(bool(t["error"]) == (t["status"] == "failed") for t in tools)
        assert "native-first" not in json.dumps(history) and "native-next" not in json.dumps(history)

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
        (root / "invalid").unlink()
        endpoint = exercise_questions(cli, host, endpoint, home, wid, aid, rejected["id"], calls, password)
        token = (home / "runtime/local-credential").read_text().strip()
        exercise_approvals(cli, endpoint, token, profiles, configure, wid, aid)
    print("PASS: Muse opt-in, native catalog, mode and effort, durable resume, replay and invalid cursor")


def timeline(endpoint, token, agent, id):
    with Wire(endpoint["listen"], token, "muse-questions") as wire:
        wire.send("fetch_agent_timeline_request", requestId=id, agentId=agent,
                  projection="canonical", direction="tail", limit=100)
        return wire.receive("fetch_agent_timeline_response", id)


def reasoning(page):
    return "".join(e["item"]["text"] for e in page["entries"] if e["item"]["type"] == "reasoning")


def inspect_wire(wire, agent, permission, *, denied=False):
    ident = str(uuid4())
    wire.send("permission.question.inspect.request", requestId=ident, agentId=agent,
              permissionId=permission)
    body = wire.receive("permission.question.inspect.response", ident)
    assert set(body) == {"requestId", "agentId", "permissionId", "questions", "error"}, body
    assert (body["requestId"], body["agentId"], body["permissionId"]) == (ident, agent, permission)
    if denied:
        assert body["questions"] is None
        assert set(body["error"]) == {"code", "message"}, body
        assert all(isinstance(value, str) and value for value in body["error"].values())
        redacted(body)
    else:
        assert body["error"] is None, body
        return body["questions"]


def exercise_questions(cli, host, endpoint, home, workspace, agent, other_agent, calls, password):
    token = (home / "runtime/local-credential").read_text().strip()
    scope = {"PILSNER_WORKSPACE_ID": workspace}

    def pending():
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            rows = cli("permit", "ls", scope=scope)
            redacted(rows)
            if rows:
                row, = rows
                return row
            time.sleep(.05)
        raise AssertionError("Muse did not present its public question")

    previous_request = None
    for turn in ("question-answer", "question-decline"):
        with Wire(endpoint["listen"], token, f"muse-inspect-{turn}") as owner:
            assert owner.server_info["features"]["pilsnerGraphicalQuestions"] is True
            owner.send("agent.timeline.set_subscription.request", agentIds=[agent], requestId="questions")
            owner.receive("agent.timeline.set_subscription.response", "questions")
            cli("send", agent, turn)
            live = owner.receive("agent_permission_request", timeout=15)
            current = pending()
            request = current["id"]
            assert live["agentId"] == agent and live["request"]["id"] == request
            assert live["request"]["metadata"]["pilsnerQuestion"] is True
            redacted(live)
            assert inspect_wire(owner, agent, request) == [
                {"header": "Color", "question": QUESTION, "choices": ["Blue"], "multiple": False},
                {"header": "Note", "question": "Any note?", "choices": [], "multiple": False},
            ]
            inspect_wire(owner, other_agent, request, denied=True)
            inspect_wire(owner, agent, str(uuid4()), denied=True)
            if previous_request is not None:
                inspect_wire(owner, agent, previous_request, denied=True)
        with PasswordWire(endpoint["listen"], password) as guest:
            inspect_wire(guest, agent, request, denied=True)
        previous_request = request
        ref = current["agentId"]
        details = cli("permit", "inspect", ref, request, scope=scope)
        assert details == {"agentId": agent, "requestId": request, "questions": [
            {"header": "Color", "question": QUESTION, "choices": ["Blue"], "multiple": False},
            {"header": "Note", "question": "Any note?", "choices": [], "multiple": False},
        ]}, details
        assert all(secret not in json.dumps(details) for secret in ("PRIVATE-", "msp-private-dialog", "native-color", "native-note"))
        redacted(cli("permit", "inspect", other_agent, request, scope=scope, fail=True))
        redacted(cli("permission", "list", agent))
        page = timeline(endpoint, token, agent, turn)
        assert page["error"] is None
        question, = page["agent"]["pendingPermissions"]
        assert question["id"] == request and question["metadata"]["pilsnerQuestion"] is True
        assert reasoning(page).endswith(summary(turn))
        redacted(page)
        before = len(calls())
        if turn == "question-answer":
            for bad in (None, {"answers": {"Color": "Blue"}}, {"answers": {"Color": "Blue", "Note": 5}}):
                command = ("permit", "allow", ref, request)
                failed = (cli(*command, scope=scope, fail=True) if bad is None else
                          cli(*command, "--input", "-", scope=scope, stdin=json.dumps(bad), fail=True))
                redacted(failed)
                assert pending() == current and len(calls()) == before
            result, = cli("permit", "allow", ref, request, "--input", "-", scope=scope,
                          stdin=json.dumps(ANSWERS))
            assert result["result"] == "allowed"
        else:
            result, = cli("permit", "deny", ref, request, "--message", REFUSAL, scope=scope)
            assert result["result"] == "denied"
        assert result["requestId"] == request
        redacted(result)
        assert cli("wait", agent, "--timeout", "30s")["status"] == "idle"
        assert not cli("permit", "ls", scope=scope)
        redacted(cli("permit", "inspect", ref, request, scope=scope, fail=True))

    native = [row for row in calls() if row["method"].startswith("userInput/")]
    assert native == [{"method": "userInput/answer", "turn": "question-answer"},
                      {"method": "userInput/cancel", "turn": "question-decline"}], native
    history = cli("logs", agent)
    redacted(history)
    restarted = host.restart()
    assert restarted["serverId"] == endpoint["serverId"]
    assert cli("logs", agent) == history
    assert not cli("permit", "ls", scope=scope)
    new_token = (home / "runtime/local-credential").read_text().strip()
    page = timeline(restarted, new_token, agent, "restarted")
    assert page["error"] is None and not page["agent"]["pendingPermissions"]
    with Wire(restarted["listen"], new_token, "muse-inspect-restarted") as owner:
        inspect_wire(owner, agent, previous_request, denied=True)
    turns = ("first", "next", "question-answer", "question-decline")
    assert reasoning(page) == "".join(map(summary, turns))
    assert "".join(e["item"]["text"] for e in page["entries"] if e["item"]["type"] == "assistant_message") == (
        "".join(f"reply:{turn}" for turn in turns)
    )
    redacted(page)
    print("PASS: Muse public summaries and questions, scoped inspection, answers, refusal and restart privacy")
    return restarted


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
        assert request.get("metadata", {}).get("pilsnerQuestion") is not True
        assert "fixture-private-" not in json.dumps(page)
        inspect_wire(wire, agent, first, denied=True)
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
