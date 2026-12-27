#!/usr/bin/env python3
"""Exercise Claude's stdio permission callbacks through a disposable CLI host."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from uuid import UUID

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


class ResolutionWire(Wire):
    capture_outbound = {"agent_stream"}

SESSION = "fe7c4f00-391f-419b-8e80-32e09e15622c"
PRIVATE = "CLAUDE-FIXTURE-PRIVATE-"
NATIVE = "claude-fixture-native-"
DENIAL = "Synthetic owner denial"
QUESTION = "Which " + PRIVATE + "color?"
NARRATION = "The blue plan costs less. Please choose a color."
NOTE = "What " + PRIVATE + "note?"
ANSWER = PRIVATE + "chosen-note"
READ_INPUT = {"file_path": "/fixture/" + PRIVATE + "file"}
PLAN_TEXT = "# Proposed " + PRIVATE + "plan\n\nDo the next fixture step."
PLAN_INPUT = {"plan": PLAN_TEXT, "other": PRIVATE + "tool-input"}
QUESTION_INPUT = {"questions": [
    {"question": QUESTION, "header": "Color", "multiSelect": True, "options": [
        {"label": "Blue", "description": PRIVATE + "blue-description"},
        {"label": "Red", "description": PRIVATE + "red-description"},
    ]},
    {"question": NOTE, "header": "Note", "multiSelect": False, "options": []},
]}
PUBLIC_QUESTIONS = [
    {"header": "Color", "question": QUESTION, "choices": ["Blue", "Red"], "multiple": True},
    {"header": "Note", "question": NOTE, "choices": [], "multiple": False},
]
CASES = ("tool-allow", "tool-deny", "question", "cancel", "plan")


def wait_for(check, what, timeout=35):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = check()
        if value:
            return value
        time.sleep(.05)
    raise AssertionError("Timed out waiting for " + what)


def peer(root):
    argv = sys.argv[3:]
    required = ("-p", "--input-format", "--output-format", "--verbose", "--include-partial-messages",
                "--permission-prompt-tool=stdio")
    assert all(flag in argv for flag in required), "wrong interactive Claude argv"
    assert all(argv[argv.index(flag) + 1] == "stream-json" for flag in ("--input-format", "--output-format"))
    assert Path.cwd() == root / "checkout"

    def emit(frame):
        print(json.dumps(frame), flush=True)

    def read():
        line = sys.stdin.readline()
        assert line, "Claude stdin closed before the callback settled"
        return json.loads(line)

    # Claude Agent SDK 0.3.326 uses a correlated initialize response before user input.
    init = read()
    assert init["type"] == "control_request" and init["request"]["subtype"] == "initialize"
    emit({"type": "control_response", "response": {
        "subtype": "success", "request_id": init["request_id"], "response": {},
    }})
    user = read()
    assert user["type"] == "user" and user["message"]["role"] == "user"
    assert user["parent_tool_use_id"] is None
    content = user["message"]["content"]
    case = content if isinstance(content, str) else content[0]["text"]
    assert case in CASES

    def request(tag, tool="Read", params=READ_INPUT):
        ident = NATIVE + tag
        emit({"type": "control_request", "request_id": ident, "request": {
            "subtype": "can_use_tool", "tool_name": tool, "tool_use_id": ident + "-use",
            "input": params,
        }})
        return ident

    def expect_response(ident, **fields):
        result = read()
        assert result == {"type": "control_response", "response": {
            "subtype": "success", "request_id": ident,
            "response": {**fields, "toolUseID": ident + "-use"},
        }}, "wrong Claude callback ID, tool use ID, or decision"
        (root / f"{case}.settled").touch()

    if case == "question":
        emit({"type": "system", "subtype": "init", "session_id": SESSION})
        mixed = {"type": "assistant", "session_id": SESSION, "message": {"content": [
            {"type": "text", "text": NARRATION},
            {"type": "tool_use", "id": NATIVE + case + "-use", "name": "AskUserQuestion",
             "input": QUESTION_INPUT},
            {"type": "text", "text": PRIVATE + "untrusted-suffix"},
        ]}}
        emit(mixed)
        emit(mixed)
        ident = request(case, "AskUserQuestion", QUESTION_INPUT)
        expect_response(ident, behavior="allow", updatedInput={
            **QUESTION_INPUT, "answers": {QUESTION: "Blue, Red", NOTE: ANSWER},
        })
    elif case == "plan":
        ident = request(case, "ExitPlanMode", PLAN_INPUT)
        expect_response(ident, behavior="allow", updatedInput=PLAN_INPUT)
    elif case == "cancel":
        withdrawn = request("withdrawn")
        wait_for((root / "cancel-withdraw").exists, "withdrawal instruction")
        emit({"type": "control_cancel_request", "request_id": withdrawn})
        wait_for((root / "cancel-successor").exists, "successor instruction")
        # A late duplicate must not become answerable or receive a reply.
        request("withdrawn")
        ident = request("successor")
        expect_response(ident, behavior="deny", message=DENIAL)
    else:
        ident = request(case)
        if case == "tool-allow":
            expect_response(ident, behavior="allow", updatedInput=READ_INPUT)
        else:
            expect_response(ident, behavior="deny", message=DENIAL)
    emit({
        "type": "result", "subtype": "success", "is_error": False, "session_id": SESSION,
        "duration_ms": 1, "duration_api_ms": 1, "num_turns": 1, "result": "Synthetic turn settled",
    })


def exercise(binary, root, capture=None):
    home, checkout = root / "home", root / "checkout"
    home.mkdir(mode=0o700)
    checkout.mkdir()
    password = "synthetic-observer-password"
    password_file = home / "observer-password"
    password_file.write_text(password + "\n")
    password_file.chmod(0o600)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "passwordFile": str(password_file),
        "providers": {
            "claude": {
                "command": sys.executable, "probe": False, "models": [{"id": "fixture"}],
                "args": ["-B", str(Path(__file__).resolve()), "--peer", str(root)],
            },
            **{name: {"disabled": True} for name in ("codex", "copilot", "opencode", "pi", "omp", "muse")},
        },
    }), encoding="utf-8")
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1", "TOKIO_WORKER_THREADS": "2"}

    def redacted(value):
        text = json.dumps(value)
        assert PRIVATE not in text and NATIVE not in text, "private Claude fields escaped"

    def cli(*args, fail=False, inspect=False, stdin=None):
        proc = subprocess.run([binary, "--home", home, "--json", *args], cwd=checkout, env=env,
                              capture_output=True, text=True, timeout=45, input=stdin)
        if not inspect:
            redacted(proc.stdout + proc.stderr)
        assert (proc.returncode != 0) == fail, (args, proc.stdout, proc.stderr)
        if fail:
            return None
        return json.loads(proc.stdout)

    def listed():
        rows = cli("permit", "ls")
        for row in rows:
            assert set(row) == {"agentId", "agentShortId", "id", "name", "description"}, row
            UUID(row["id"])
        return rows

    def pending():
        row, = wait_for(listed, "pending Claude request")
        return row

    def approve(current, action, *args, stdin=None):
        row, = cli("permit", action, current["agentId"], current["id"], *args, stdin=stdin)
        assert row["requestId"] == current["id"]
        assert row["result"] == {"allow": "allowed", "deny": "denied"}[action]

    def done(aid, case):
        wait_for((root / f"{case}.settled").exists, "verified native response")
        result = cli("wait", aid, "--timeout", "30s")
        assert result["status"] == "idle" and result.get("sessionId") == SESSION, result
        assert listed() == []

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        wid = cli("workspace", "create", checkout)["id"]

        def create():
            return cli("rpc", "agent.create", json.dumps({"provider": "claude", "workspaceId": wid}))["id"]

        # Separate agents avoid mistaking a resumed provider turn for response delivery.
        other = create()
        for case in ("tool-allow", "tool-deny"):
            agent = create()
            cli("send", agent, case)
            current = pending()
            assert not (root / f"{case}.settled").exists()
            cli("permit", "allow", other, current["id"], fail=True)
            cli("permit", "inspect", current["agentId"], current["id"], fail=True)
            cli("permit", "allow", current["agentId"], current["id"], "--input", "{}", fail=True)
            assert listed() == [current] and not (root / f"{case}.settled").exists()
            if case == "tool-allow":
                approve(current, "allow")
            else:
                approve(current, "deny", "--message", DENIAL)
            done(agent, case)
            cli("permit", "allow", current["agentId"], current["id"], fail=True)

        agent = create()
        token = (home / "runtime/local-credential").read_text().strip()
        plan_agent = create()
        with ResolutionWire(endpoint["listen"], token, "claude-plan-fixture", capture) as wire, \
                ResolutionWire(endpoint["listen"], token, "claude-modern-plan", capture, owned=True) as modern, \
                Wire(endpoint["listen"], token, "claude-no-plan-subscription") as outsider:
            wire.send("agent.timeline.set_subscription.request", requestId="subscribe-plan", agentIds=[plan_agent])
            wire.receive("agent.timeline.set_subscription.response", "subscribe-plan")
            modern.send("agent.timeline.set_subscription.request", requestId="modern-plan", agentIds=[plan_agent])
            owned = modern.receive("agent.timeline.set_subscription.response", "modern-plan")["subscriptionId"]
            cli("send", plan_agent, "plan")
            event = wire.receive("agent_permission_request", timeout=15)["request"]
            assert event["kind"] == "plan" and event["metadata"]["planText"] == PLAN_TEXT
            assert [choice["id"] for choice in event["actions"]] == ["implement", "dismiss"]
            redacted({**event, "metadata": {}})
            wire.send("fetch_agent_request", requestId="fetch-plan", agentId=plan_agent)
            fetched = wire.receive("fetch_agent_response")["agent"]["pendingPermissions"]
            assert fetched[0]["metadata"]["planText"] == PLAN_TEXT
            wire.send("fetch_agent_timeline_request", requestId="plan-history", agentId=plan_agent)
            timeline = wire.receive("fetch_agent_timeline_response", "plan-history")
            assert timeline["agent"]["pendingPermissions"][0]["metadata"]["planText"] == PLAN_TEXT
            wire.send("fetch_agent_timeline_request", requestId="plan-activity",
                      agentId=plan_agent, logActivity=True)
            redacted(wire.receive("fetch_agent_timeline_response", "plan-activity"))
            wire.send("agent_permission_response", agentId=plan_agent, requestId=event["id"],
                      response={"behavior": "allow", "selectedActionId": "implement"})
            wire.receive("agent_permission_resolved", timeout=15)
            for attempt in range(20):
                observed = modern.receive("agent_stream", timeout=15)
                if observed["event"]["type"] == "permission_resolved":
                    assert observed["subscriptionId"] == owned and observed["agentId"] == plan_agent
                    assert observed["event"]["requestId"] == event["id"]
                    break
            else:
                raise AssertionError("missing nested permission resolution")
            outsider.send("ping", requestId="outside-barrier")
            outsider.receive("pong", "outside-barrier",
                             reject_unexpected=("agent_permission_resolved", "agent_stream"))
        done(plan_agent, "plan")
        redacted(cli("logs", plan_agent))
        with Wire(endpoint["listen"], token, "configured-plan-reader",
                  extra_capabilities={"claude_plan_history": True}) as reader, \
                Wire(endpoint["listen"], token, "plan-password-observer",
                     extra_capabilities={"claude_plan_history": True},
                     auth={"kind": "password", "password": password}) as observer, \
                Wire(endpoint["listen"], token, "plain-plan-reader") as generic:
            for wire in (reader, observer, generic):
                wire.send("fetch_agent_timeline_request", requestId="resolved-plan", agentId=plan_agent)
            entries = reader.receive("fetch_agent_timeline_response", "resolved-plan")["entries"]
            assert [entry["item"]["detail"]["text"] for entry in entries
                    if entry["item"].get("detail", {}).get("type") == "plan"] == [PLAN_TEXT]
            for wire in (observer, generic):
                redacted(wire.receive("fetch_agent_timeline_response", "resolved-plan"))

        with Wire(endpoint["listen"], token, "claude-question-fixture") as wire:
            wire.send("agent.timeline.set_subscription.request", requestId="subscribe", agentIds=[agent])
            wire.receive("agent.timeline.set_subscription.response", "subscribe")
            cli("send", agent, "question")
            live = wire.receive("agent_permission_request", timeout=15)
            redacted(live)
            question = pending()
            assert live["agentId"] == agent and live["request"]["id"] == question["id"]
            assert live["request"]["metadata"]["pilsnerQuestion"] is True
            assert not live["request"].get("input")
            wire.send("fetch_agent_timeline_request", requestId="pending", agentId=agent,
                      projection="canonical", direction="tail", limit=40)
            activity = wire.receive("fetch_agent_timeline_response", "pending")
            redacted(activity)
            marker, = activity["agent"]["pendingPermissions"]
            assert marker["id"] == question["id"] and marker["metadata"]["pilsnerQuestion"] is True

        req, ref = question["id"], question["agentId"]
        cli("permission", "list", agent)
        cli("permit", "inspect", other, req, fail=True)
        details = cli("permit", "inspect", ref, req, inspect=True)
        assert details == {"agentId": agent, "requestId": req, "questions": PUBLIC_QUESTIONS}
        for wrong in (None, {"answers": {"Color": "Blue"}},
                      {"answers": {QUESTION: "Blue", NOTE: "Wrong key"}},
                      {"answers": {"Color": "Blue", "Note": 5}},
                      {"answers": {"Color": "Blue", "Note": "Other"}, "questions": []}):
            args = ("permit", "allow", ref, req)
            if wrong is None:
                cli(*args, fail=True)
            else:
                cli(*args, "--input", "-", stdin=json.dumps(wrong), fail=True)
            assert listed() == [question] and not (root / "question.settled").exists()
        approve(question, "allow", "--input", "-", stdin=json.dumps({
            "answers": {"Color": "Blue, Red", "Note": ANSWER},
        }))
        done(agent, "question")
        cli("permit", "inspect", ref, req, fail=True)
        history = cli("logs", agent)
        assert [row["data"]["text"] for row in history if row["kind"] == "text_delta"] == [
            NARRATION, "Synthetic turn settled",
        ]

        cancelled_agent = create()
        cli("send", cancelled_agent, "cancel")
        withdrawn = pending()
        (root / "cancel-withdraw").touch()
        wait_for(lambda: listed() == [], "native cancellation to remove the request")
        cli("permit", "allow", withdrawn["agentId"], withdrawn["id"], fail=True)
        (root / "cancel-successor").touch()
        successor = pending()
        assert successor["id"] != withdrawn["id"]
        approve(successor, "deny", "--message", DENIAL)
        done(cancelled_agent, "cancel")

        assert host.restart()["serverId"] == endpoint["serverId"]
        assert cli("logs", agent) == history and listed() == []
        cli("permit", "inspect", ref, req, fail=True)
        redacted(host.log.read_text())
    print("PASS: Claude stdio consent, denial, private plans and questions, correlation, cancellation and restart")


if __name__ == "__main__":
    if len(sys.argv) >= 4 and sys.argv[1] == "--peer":
        peer(Path(sys.argv[2]))
    elif len(sys.argv) in (2, 3) and Path(sys.argv[1]).is_absolute():
        with tempfile.TemporaryDirectory(prefix="pilsner-claude-permissions-") as directory:
            frames = []
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve(), frames)
            resolutions = [
                frame for _, frame in frames
                if frame["message"]["payload"]["event"]["type"] == "permission_resolved"
            ]
            assert len(resolutions) == 2, resolutions
            if len(sys.argv) == 3:
                Path(sys.argv[2]).write_text(json.dumps(resolutions))
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
