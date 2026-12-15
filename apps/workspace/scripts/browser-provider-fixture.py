"""Synthetic Codex JSON-RPC peer that never reads provider configuration or credentials."""
import json
import pathlib
import sys
import time

gates = pathlib.Path(sys.argv[1])
assert sys.argv[2:] == ["app-server"]


def read():
    line = sys.stdin.readline()
    return json.loads(line) if line else None


def output(value):
    print(json.dumps(value), flush=True)


def resolve(request, value):
    output({"jsonrpc": "2.0", "id": request["id"], "result": value})


def emit(method, params):
    output({"jsonrpc": "2.0", "method": method, "params": params})


request = read()
assert request["method"] == "initialize"
resolve(request, {"userAgent": "pilsner-browser-fixture"})
assert read()["method"] == "initialized"
request = read()
assert request["method"] in ("thread/start", "thread/resume")
thread = "synthetic-browser-thread"
resolve(request, {"thread": {"id": thread}})
while (request := read()) is not None:
    assert request["method"] == "turn/start"
    prompt = request["params"]["input"][0]["text"]
    first = "Grow a citrus tree" in prompt
    turn = "turn-one" if first else "turn-two"
    resolve(request, {"turn": {"id": turn}})
    emit("turn/started", {"threadId": thread, "turn": {"id": turn}})
    reply = ["The seed has sprouted.", " The orchard is growing."] if first else [
        "Water it slowly.", " Give it plenty of light."
    ]
    for index, delta in enumerate(reply):
        if first:
            gate = gates / ("begin-stream" if index == 0 else "release-stream")
            deadline = time.monotonic() + 30
            while not gate.exists():
                assert time.monotonic() < deadline, "The browser fixture did not release the stream"
                time.sleep(0.025)
        emit("item/agentMessage/delta", {"threadId": thread, "turnId": turn, "delta": delta})
    emit("turn/completed", {"threadId": thread, "turn": {"id": turn, "status": "completed"}})
