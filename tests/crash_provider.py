"""Synthetic Codex peer for process crash testing. No provider state is imported."""
import json
from pathlib import Path
import sys

root = Path(sys.argv[1])
assert sys.argv[2:] == ["app-server"]
thread = "synthetic-crash-thread"
log = root / "provider.jsonl"
native = root / "native.json"


def emit(value):
    print(json.dumps({"jsonrpc": "2.0", **value}), flush=True)


def record(method, **details):
    with log.open("a", encoding="utf-8") as output:
        print(json.dumps({"method": method, **details}), file=output)


def save(value):
    draft = native.with_suffix(".tmp")
    draft.write_text(json.dumps(value))
    draft.replace(native)


for line in sys.stdin:
    request = json.loads(line)
    method, params = request["method"], request.get("params", {})
    if method == "initialized":
        continue
    if method == "initialize":
        result = {"userAgent": "pilsner-crash-fixture/0.155.0"}
    elif method in ("thread/start", "thread/resume"):
        if method == "thread/start":
            assert not native.exists()
            save({thread: []})
        else:
            assert params["threadId"] == thread
        record(method, thread=thread)
        result = {"thread": {"id": thread}}
    elif method == "turn/start":
        prompt = params["input"][0]["text"]
        assert params["threadId"] == thread
        history = json.loads(native.read_text())
        turn = f"turn-{len(history[thread]) + 1}"
        emit({"id": request["id"], "result": {"turn": {"id": turn}}})
        record(method, prompt=prompt, thread=thread)
        emit({"method": "turn/started", "params": {"threadId": thread, "turn": {"id": turn}}})
        text = "durable partial reply" if prompt == "hold during crash" else "completed: " + prompt
        emit({"method": "item/agentMessage/delta", "params": {"threadId": thread, "turnId": turn, "delta": text}})
        if prompt == "hold during crash":
            # Never report completion; EOF after the daemon exits ends the process.
            continue
        item = {"id": turn, "status": "completed"}
        history[thread].append(item)
        save(history)
        emit({"method": "turn/completed", "params": {"threadId": thread, "turn": item}})
        continue
    elif method == "thread/read":
        selected = params["threadId"]
        history = json.loads(native.read_text())
        item = {"id": selected, "historyMode": "legacy", "status": {"type": "idle"}}
        if params["includeTurns"]:
            item["turns"] = history[selected]
        result = {"thread": item}
    elif method == "thread/fork":
        assert params["threadId"] == thread and params["excludeTurns"] is True
        history = json.loads(native.read_text())
        history["unconfirmed-fork"] = history[thread].copy()
        save(history)
        record(method, source=thread, fork="unconfirmed-fork")
        # Fork exists but the daemon has no confirmation when the test kills it.
        continue
    else:
        raise AssertionError(f"unexpected fixture method {method}")
    emit({"id": request["id"], "result": result})
