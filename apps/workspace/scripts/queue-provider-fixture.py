"""A synthetic Codex app server. It only reads fixture prompts over stdio."""

import json
import pathlib
import sys

home = pathlib.Path(sys.argv[1])
assert sys.argv[2:] == ["app-server"]


def read():
    line = sys.stdin.readline()
    return json.loads(line) if line else None


def write(value):
    print(json.dumps({"jsonrpc": "2.0", **value}), flush=True)


def answer(request, result):
    write({"id": request["id"], "result": result})


def event(method, **params):
    write({"method": method, "params": {"threadId": thread, **params}})


def record(kind, text):
    with (home / "provider-events.jsonl").open("a", encoding="utf-8") as log:
        print(json.dumps({"kind": kind, "text": text}), file=log)


request = read()
assert request["method"] == "initialize"
answer(request, {"userAgent": "pilsner-queue-fixture"})
assert read()["method"] == "initialized"
request = read()
assert request["method"] in ("thread/start", "thread/resume")
thread = "synthetic-queue-thread"
assert request["method"] != "thread/resume" or request["params"]["threadId"] == thread
answer(request, {"thread": {"id": thread}})

for index in range(10):
    request = read()
    if request is None:
        break
    assert request["method"] == "turn/start"
    prompt = request["params"]["input"][0]["text"]
    turn = f"fixture-{index}"
    answer(request, {"turn": {"id": turn}})
    event("turn/started", turn={"id": turn})
    record("start", prompt)
    status = "completed"
    if prompt == "Hold fixture turn":
        event("item/agentMessage/delta", turnId=turn, delta="Waiting for a queue action.")
        request = read()
        assert request is not None and request["method"] == "turn/interrupt"
        assert request["params"]["turnId"] == turn
        answer(request, {})
        record("interrupt", prompt)
        status = "interrupted"
    else:
        event("item/agentMessage/delta", turnId=turn, delta=f"Fixture received: {prompt}")
    event("turn/completed", turn={"id": turn, "status": status})
