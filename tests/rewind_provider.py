"""Synthetic Codex stdio app server with independently recorded native history."""

import json
import os
import pathlib
import sys
import time

home = pathlib.Path(sys.argv[1])
if sys.argv[2:] in (["--version"], ["-V"]):
    print("codex-cli 0.155.0")
    raise SystemExit(0)
assert sys.argv[2:] == ["app-server"]

history_file = home / "native-history.json"
events_file = home / "native-events.jsonl"
source = "fixture-source"
fork = "fixture-rewound"
bound = None


def write(value):
    print(json.dumps({"jsonrpc": "2.0", **value}), flush=True)


def answer(request, result):
    write({"id": request["id"], "result": result})


def event(method, **params):
    write({"method": method, "params": {"threadId": bound, **params}})


def record(method, **data):
    with events_file.open("a", encoding="utf-8") as log:
        print(json.dumps({"method": method, **data}), file=log)


def load():
    return json.loads(history_file.read_text()) if history_file.exists() else {}


def save(history):
    staging = history_file.with_suffix(f".{os.getpid()}.tmp")
    staging.write_text(json.dumps(history), encoding="utf-8")
    staging.replace(history_file)


for line in sys.stdin:
    request = json.loads(line)
    method = request["method"]
    params = request.get("params", {})
    if method == "initialize":
        answer(request, {"userAgent": "pilsner-fixture/0.155.0"})
    elif method == "initialized":
        continue
    elif method in ("thread/start", "thread/resume"):
        history = load()
        if method == "thread/start":
            assert source not in history, "follow-up must resume, not start a new session"
            bound = source
            history[bound] = []
            save(history)
        else:
            bound = params["threadId"]
            assert bound in history
        record(method, thread=bound)
        answer(request, {"thread": {"id": bound}})
    elif method == "thread/read":
        thread = params["threadId"]
        item = {"id": thread, "historyMode": "legacy", "status": {"type": "idle"}}
        if params["includeTurns"]:
            item["turns"] = load()[thread]
        answer(request, {"thread": item})
    elif method == "thread/fork":
        history = load()
        thread = params["threadId"]
        assert thread == source and fork not in history
        assert params["excludeTurns"] is True
        assert params["persistExtendedHistory"] is True
        assert "beforeTurnId" not in params
        history[fork] = history[thread].copy()
        save(history)
        record(method, thread=thread, fork=fork)
        if (home / "drop-fork-reply").exists():
            raise SystemExit(0)
        answer(request, {"thread": {"id": fork, "forkedFromId": thread}})
    elif method == "thread/rollback":
        history = load()
        thread, count = params["threadId"], params["numTurns"]
        assert thread == fork and count == 2
        del history[thread][-count:]
        save(history)
        record(method, thread=thread, count=count)
        answer(request, {"thread": {"id": thread}})
    elif method == "turn/start":
        assert bound is not None
        prompt = params["input"][0]["text"]
        history = load()
        turn = f"{bound}-{len(history[bound]) + 1}"
        answer(request, {"turn": {"id": turn}})
        event("turn/started", turn={"id": turn})
        if (home / "hold-compaction").exists() and bound == source and not history[bound]:
            compaction = {"id": "fixture-compaction", "type": "contextCompaction"}
            event("item/started", turnId=turn, item=compaction)
            deadline = time.monotonic() + 30
            while (home / "hold-compaction").exists():
                assert time.monotonic() < deadline, "browser did not release compaction"
                time.sleep(0.02)
            event("item/completed", turnId=turn, item=compaction)
            event("thread/compacted", turnId=turn)
        event("item/agentMessage/delta", turnId=turn, delta="Fixture response: " + prompt)
        item = {"id": turn, "status": "completed"}
        history[bound].append(item)
        save(history)
        record(method, thread=bound, prompt=prompt, turn=turn)
        event("turn/completed", turn=item)
    else:
        raise AssertionError(f"unexpected fixture request {method}")
