"""A synthetic stdio Codex peer; it never opens real provider state."""
import json
import pathlib
import sys

home = pathlib.Path(sys.argv[1])
assert sys.argv[2:] == ["app-server"]
thread = "archive-fixture-thread"
events = home / "archive-fixture.jsonl"


def emit(value):
    print(json.dumps({"jsonrpc": "2.0", **value}), flush=True)


def record(method, **params):
    with events.open("a", encoding="utf-8") as log:
        print(json.dumps({"method": method, **params}), file=log)


for line in sys.stdin:
    request = json.loads(line)
    method, params = request["method"], request.get("params", {})
    if method == "initialize":
        result = {"userAgent": "pilsner-archive-fixture/0.155.0"}
    elif method == "initialized":
        continue
    elif method in ("thread/start", "thread/resume"):
        if method == "thread/resume":
            assert params["threadId"] == thread
        record(method, thread=thread)
        result = {"thread": {"id": thread}}
    elif method == "thread/read":
        assert params["threadId"] == thread
        saved = {"id": thread, "historyMode": "legacy", "status": {"type": "idle"}}
        if params["includeTurns"]:
            turns = [e for e in map(json.loads, events.read_text().splitlines()) if e["method"] == "turn/start"]
            saved["turns"] = [{"id": row["turn"], "status": "completed", "items": [
                {"type": "userMessage", "id": "user-" + row["turn"],
                 "content": [{"type": "text", "text": row["prompt"]}]},
                {"type": "agentMessage", "id": "reply-" + row["turn"],
                 "text": "Fixture received: " + row["prompt"]},
            ]} for row in turns]
        result = {"thread": saved}
    elif method == "turn/start":
        prompt = params["input"][0]["text"]
        assert params["threadId"] == thread
        turn = "follow-up" if prompt == "Continue the unarchived conversation" else "initial-turn"
        emit({"id": request["id"], "result": {"turn": {"id": turn}}})
        record(method, thread=thread, prompt=prompt, turn=turn)
        emit({"method": "turn/started", "params": {"threadId": thread, "turn": {"id": turn}}})
        emit({"method": "item/agentMessage/delta", "params": {"threadId": thread, "turnId": turn,
                                                           "delta": "Fixture received: " + prompt}})
        emit({"method": "turn/completed", "params": {"threadId": thread, "turn": {"id": turn, "status": "completed"}}})
        continue
    else:
        raise AssertionError(f"unexpected fixture method {method}")
    emit({"id": request["id"], "result": result})
