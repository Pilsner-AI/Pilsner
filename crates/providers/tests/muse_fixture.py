"""Synthetic MSP peer; never executes commands or opens the real Muse store."""
import json
import os
import sys
import uuid

assert sys.argv[1:] == ["fixture-base", "serve", "--sandbox-network", "proxy-only"]
mode = os.environ["MUSE_FIXTURE"]
session = "fixture-session"
turn = "fixture-turn"
seen = set()

def read(method):
    msg = json.loads(sys.stdin.readline())
    assert msg["jsonrpc"] == "2.0" and msg["method"] == method, msg
    command = msg["params"].get("commandId")
    if command:
        assert uuid.UUID(command).version == 7 and command not in seen
        seen.add(command)
    return msg

def send(**message):
    print(json.dumps({"jsonrpc": "2.0", **message}), flush=True)

def reply(request, **result):
    send(id=request["id"], result=result)

def event(method, **params):
    send(method=method, params={"sessionId": session, **params})

def ack(request, **result):
    reply(request, commandId=request["params"]["commandId"], status="accepted", **result)

init = read("initialize")
assert init["params"]["capabilities"]["experimentalApi"] is True
fingerprint = "sha256:e0e163db6ccf00dbe68402ce55d6319b3edc33c421f31e9583b587b2de8a118f"
reply(init, schema={"fingerprint": fingerprint if mode != "wrong-schema" else "fixture-unsupported"})
if mode == "wrong-schema":
    assert not sys.stdin.readline()
    sys.exit()
assert "id" not in read("initialized")

resume = mode in ("resume", "wrong-session", "pending")
opened = read("session/resume" if resume else "session/start")
assert opened["params"]["config"] == {"mcpServers": {}}
if resume:
    assert opened["params"]["sessionId"] == session and opened["params"]["excludeItems"] is True
else:
    assert opened["params"]["workspaceRoot"] == os.getcwd()
    assert opened["params"]["modelId"] == "fixture-model"
    assert opened["params"]["approvalMode"] == "denyUnmatched"
event("item/completed", item={"itemId": "stale", "kind": "agentMessage", "turnId": "old-turn",
                               "revision": 2, "text": "Do not replay"})
reply(opened, session={
    "sessionId": session if mode != "wrong-session" else "different",
    "workspaceRoot": os.getcwd(), "status": "idle", "activeTurnId": None,
    "providerId": "fixture-provider", "modelId": "old" if resume else "fixture-model",
    "approvalMode": {"mode": "onRequest" if resume else "denyUnmatched"},
}, viewCursor="fixture-cursor", pendingRequests=[{}] if mode == "pending" else [])
if mode in ("wrong-session", "pending"):
    assert not sys.stdin.readline()
    sys.exit()
if resume:
    op = read("session/setApprovalMode")
    assert op["params"]["mode"] == "denyUnmatched"
    ack(op, effectiveMode={"mode": "denyUnmatched"})
    op = read("session/setModel")
    assert op["params"]["model"] == {"providerId": "fixture-provider", "modelId": "fixture-model"}
    ack(op)
prompt = read("turn/start")
assert prompt["params"]["sessionId"] == session and prompt["params"]["reasoningEffort"] == "high"
assert prompt["params"]["ifBusy"] == "queue"
assert prompt["params"]["input"] == [{"type": "text", "text": "fixture prompt"}]
event("turn/started", commandId=prompt["params"]["commandId"], turnId=turn)
if mode == "queued":
    ack(prompt, turnId=turn, disposition="queued")
    assert not sys.stdin.readline()
    sys.exit()
if mode == "cancel":
    ack(prompt, turnId=turn, disposition="started")
    event("item/started", item={"itemId": "cancelled-tool", "kind": "toolCall", "turnId": turn,
                                 "revision": 1, "status": "inProgress", "tool": "Read"})
    event("item/completed", item={"itemId": "ready", "kind": "agentMessage", "turnId": turn,
                                  "revision": 1, "text": "ready"})
    op = read("turn/interrupt")
    assert op["params"]["turnId"] == turn and op["params"]["sessionId"] == session
    event("turn/completed", turnId=turn, terminal="cancelled")
    ack(op, turnId=turn)
elif mode == "approval":
    ack(prompt, turnId=turn, disposition="started")
    send(method="approval/request", id="approval", params={"sessionId": session, "rawArgs": "fixture-private"})
    decision = json.loads(sys.stdin.readline())
    assert decision["id"] == "approval" and decision.get("error", {}).get("code") == -32601
    assert not sys.stdin.readline()
elif mode == "timeout":
    sys.stdin.readline()

elif mode.startswith("question"):
    def question(method, **extra):
        event(method, **{
            "sessionId": session, "turnId": turn, "userInputId": "question-1",
            "itemId": "question-item", "toolCallId": "tool-call", "toolName": "request_user_input",
            "questions": questions, **extra,
        })

    questions = [
        {"id": "native-color", "header": "Color", "question": "Which color?",
         "options": [{"label": "Blue", "preview": {"content": "fixture-private-preview"}}],
         "selection": {"mode": "single"}},
        {"id": "native-size", "header": "Sizes", "question": "Which sizes?",
         "options": [{"label": "Small"}, {"label": "Large"}],
         "selection": {"mode": "multiple", "minSelections": 2, "maxSelections": 2}},
        {"id": "native-custom", "header": "Note", "question": "What should I check?",
         "options": [], "selection": {"mode": "single"}},
        {"id": "native-optional", "header": "Extra", "question": "Anything extra?",
         "options": [{"label": "One"}], "selection": {"mode": "multiple", "minSelections": 0}},
    ]
    interactive = mode != "question-no-listener"
    assert init["params"]["capabilities"]["userInputDialogs"] is interactive
    ack(prompt, turnId=turn, disposition="started")
    question("userInput/requested", sessionId="foreign")
    question("userInput/requested", turnId="stale")
    event("userInput/settled", userInputId="settled-stale", outcome="interrupted")
    question("userInput/requested", userInputId="settled-stale", questions=[])
    if mode == "question-malformed":
        questions[0]["isSecret"] = True
    if mode in ("question-malformed", "question-no-listener", "question-conflict"):
        question("userInput/requested")
    if mode == "question-malformed":
        assert not sys.stdin.readline()
        sys.exit()
    if mode != "question-no-listener":
        callback = {"sessionId": session, "turnId": turn, "userInputId": "question-1",
                    "itemId": "question-item", "toolCallId": "tool-call", "toolName": "request_user_input",
                    "questions": questions}
        if mode == "question-conflict":
            callback["toolCallId"] = "wrong-call"
        send(id="presentation", method="userInput/request", params=callback)
        receipt = json.loads(sys.stdin.readline())
        assert receipt["id"] == "presentation"
        if mode == "question-conflict":
            assert "error" in receipt and not sys.stdin.readline()
            sys.exit()
        assert receipt["result"] == {}
        question("userInput/requested")
    answer = mode in ("question-answer", "question-mismatched", "question-wrong-ack")
    op = read("userInput/answer" if answer else "userInput/cancel")
    assert op["params"]["sessionId"] == session and op["params"]["userInputId"] == "question-1"
    expected = [
        {"questionId": "native-color", "selectedLabel": "Blue"},
        {"questionId": "native-size", "selectedLabels": ["Large", "Small"]},
        {"questionId": "native-custom", "freeText": "My exact note"},
        {"questionId": "native-optional", "selectedLabels": []},
    ] if answer else []
    assert op["params"].get("answers", []) == expected
    assert op["params"].get("reason") == ("Refused in test" if mode == "question-refusal" else None)
    outcome = "answered" if answer else "cancelled"
    settled = {"userInputId": "question-1", "answers": expected, "outcome": outcome,
               "decidedByCommandId": op["params"]["commandId"]}
    if mode == "question-mismatched":
        event("userInput/settled", **{**settled, "decidedByCommandId": "other-command"})
        assert not sys.stdin.readline()
        sys.exit()
    if mode == "question-wrong-ack":
        ack(op, userInputId="different")
        assert not sys.stdin.readline()
        sys.exit()
    if mode == "question-turn-cancel":
        interrupt = read("turn/interrupt")
        assert interrupt["params"]["sessionId"] == session and interrupt["params"]["turnId"] == turn
        event("userInput/settled", **settled)
        event("turn/completed", turnId=turn, terminal="cancelled")
        ack(interrupt, turnId=turn)
        ack(op, userInputId="question-1")
    elif mode in ("question-answer", "question-refusal"):
        event("userInput/settled", **settled)
        question("userInput/requested", questions=[])
        event("turn/completed", turnId=turn, terminal="completed")
        ack(op, userInputId="question-1")
    else:
        ack(op, userInputId="question-1")
        event("userInput/settled", **settled)
        event("turn/completed", turnId=turn, terminal="completed")
elif mode.startswith("reasoning"):
    def reason(method, revision, summary, **overrides):
        event(method, item={
            "itemId": "thought", "turnId": turn, "revision": revision,
            "kind": "reasoning", "summary": summary, "text": "fixture-private-raw-text",
            **overrides,
        })

    def delta(value, **overrides):
        event("item/delta", **{
            "itemId": "thought", "field": "summary.0", "delta": value, **overrides,
        })

    reason("item/completed", 100, ["fixture-private-old"], turnId="old-turn")
    delta("fixture-private-unbound")
    reason("item/started", 1, [""])
    delta("fixture-private-foreign", sessionId="foreign")
    delta("fixture-private-foreign-turn", turnId="foreign")
    delta("fixture-private-wrong-field", field="text")
    delta("Plan")
    if mode == "reasoning-divergent":
        reason("item/completed", 2, ["fixture-private-replacement"])
    elif mode == "reasoning-overflow":
        delta("fixture-private-out-of-bounds", field="summary.64")
    else:
        reason("item/updated", 1, ["fixture-private-repeated"])
        reason("item/updated", 2, ["Plan A"])
        delta("Check", field="summary.1")
        reason("item/completed", 3, ["Plan A", "Check done", "Last"])
        reason("item/completed", 4, ["Plan A", "Check done", "Last", "fixture-private-late"])
        delta("fixture-private-post-completion", field="summary.2")
        reason("item/completed", 1, ["Snapshot only"], itemId="second-thought")
        event("item/completed", item={"itemId": "answer", "kind": "agentMessage",
                                      "turnId": turn, "revision": 1, "text": "Answer"})
        event("turn/completed", turnId=turn, terminal="completed")
    ack(prompt, turnId=turn, disposition="started")
elif mode == "events":
    def usage(input_count=30, output_count=7, total=37, cost=None, **overrides):
        cumulative = {"promptTokens": input_count, "outputTokens": output_count,
                      "totalTokens": total, "cacheReadTokens": 14}
        if cost is not None:
            cumulative["cost"] = cost
        event("session/tokenUsage", **{
            "turnId": turn, "promptTokens": 10, "totalTokens": 12, "cumulative": cumulative,
            "usage": {"inputTokens": 100, "outputTokens": 2, "cachedTokens": 4,
                      "reasoningTokens": 1, "cacheWriteTokens": 3}, **overrides,
        })

    def tool(method, item_id, revision, status, **overrides):
        event(method, item={
            "itemId": item_id, "turnId": turn, "revision": revision, "kind": "toolCall",
            "status": status, "tool": "file_reader", "callId": "call-1",
            "argsJson": "fixture-private-args", "visibleOutput": "fixture-private-result",
            "failureReason": "fixture-private-error", **overrides,
        })

    event("session/contextUsage", usedTokens=12, windowTokens=200, sessionId="foreign")
    event("session/contextUsage", usedTokens=12, windowTokens=200, turnId="old-turn")
    event("session/contextUsage", usedTokens=12, windowTokens=200)
    event("session/contextUsage", usedTokens=12, windowTokens=200)
    usage(turnId="old-turn")
    usage(sessionId="foreign")
    usage(input_count=-1)
    usage(cost={"usd": 0.021, "partial": False})
    usage(cost={"usd": 0.021, "partial": False})
    usage(input_count=29, output_count=6, total=35)
    usage(input_count=40, output_count=9, total=49, cost={"usd": 0.025, "partial": True})
    event("session/contextUsage", usedTokens=8)
    event("session/contextUsage", usedTokens=-5, windowTokens=200)

    tool("item/started", "foreign-item", 1, "inProgress", turnId="old-turn")
    tool("item/started", "tool-a", 1, "inProgress", callId="private-native-call")
    tool("item/updated", "tool-a", 2, "inProgress")
    tool("item/completed", "tool-a", 2, "failed")
    tool("item/completed", "tool-a", 3, "completed", tool="changed", callId="changed")
    tool("item/updated", "tool-a", 4, "inProgress")
    tool("item/completed", "tool-b", 2, "failed")
    tool("item/completed", "tool-c", 2, "cancelled", callId="bad\nid", tool="bad\nname")
    event("item/delta", itemId="tool-a", field="output", delta="fixture-private-delta")
    tool("item/started", "private-native-foreground-z", 1, "inProgress", tool="foreground_z")
    tool("item/started", "private-native-foreground-a", 1, "inProgress", tool="foreground_a")
    tool("item/started", "background", 1, "inProgress", tool="background_tool")
    tool("item/updated", "background", 2, "inProgress", background=True, backgroundInitiator="fixture-private-background")
    tool("item/updated", "background", 3, "inProgress", background=False)
    tool("item/completed", "question-tool", 1, "completed", tool="request_user_input")
    tool("item/completed", "child-tool", 1, "completed", childSessionId="fixture-private-child")
    tool("item/completed", "bad-completed", 1, "inProgress")
    tool("item/started", "bad-started", 1, "completed")
    tool("item/started", "invalid-revision", 1 << 53, "inProgress")
    event("turn/completed", turnId="old-turn", terminal="cancelled")
    event("turn/completed", turnId=turn, terminal="completed")
    tool("item/completed", "private-native-foreground-z", 2, "completed")
    ack(prompt, turnId=turn, disposition="started")
else:
    event("item/started", item={"itemId": "reply", "kind": "agentMessage", "turnId": turn, "revision": 1})
    event("item/delta", itemId="reply", field="text", delta="Hello")
    event("item/completed", item={"itemId": "reply", "kind": "agentMessage", "turnId": turn,
                                  "revision": 2, "text": "Hello world"})
    event("item/completed", item={"itemId": "reply", "kind": "agentMessage", "turnId": turn,
                                  "revision": 2, "text": "Hello world"})
    event("turn/completed", turnId="old-turn", terminal="failed")
    event("turn/completed", turnId=turn, terminal="completed")
    ack(prompt, turnId=turn, disposition="started")
