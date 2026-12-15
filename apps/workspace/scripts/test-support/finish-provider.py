"""Synthetic Codex with deterministic finish, denial, failure, and held turns."""
import json
from pathlib import Path
import select
import sys
from uuid import uuid4

root = Path(sys.argv[1])
assert sys.argv[2:] == ["app-server"]
thread = None
active = None
gate = None
denial = 101


def send(**frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)


def event(method, **params):
    send(method=method, params={"threadId": thread, **params})


def finish(status, error=None):
    global active, gate
    turn = {"id": active, "status": status}
    if error:
        turn["error"] = {"message": error}
    event("turn/completed", turn=turn)
    active = gate = None


def complete(label):
    event("item/agentMessage/delta", turnId=active, delta=label + " ")
    event("item/agentMessage/delta", turnId=active, delta="finished")
    finish("completed")


while True:
    if gate is not None and gate.exists():
        complete(gate.name)
    if gate is not None and not select.select([sys.stdin], [], [], 0.02)[0]:
        continue
    line = sys.stdin.readline()
    if not line:
        break
    frame = json.loads(line)
    method = frame.get("method")
    request_id = frame.get("id")
    params = frame.get("params", {})
    if method == "initialized":
        continue
    if method is None:
        assert request_id == denial and frame["result"]["decision"] == "decline", frame
        complete("Permission denied")
    elif method == "initialize":
        send(id=request_id, result={"userAgent": "codex/0.159.0"})
    elif method in ("thread/start", "thread/resume"):
        thread = params.get("threadId") or "finish-thread-" + uuid4().hex
        send(id=request_id, result={"thread": {"id": thread}})
    elif method == "turn/start":
        active = uuid4().hex
        send(id=request_id, result={"turn": {"id": active}})
        event("turn/started", turn={"id": active})
        prompt = params["input"][0]["text"]
        if prompt.startswith("gate:"):
            gate = root / prompt.removeprefix("gate:")
            event("item/agentMessage/delta", turnId=active, delta="Waiting at " + gate.name + ". ")
        elif prompt == "Ask permission":
            send(id=denial, method="item/commandExecution/requestApproval",
                 params={"threadId": thread, "turnId": active, "itemId": "fixture-item",
                         "command": "echo fixture", "reason": "synthetic permission"})
        elif prompt == "Fail turn":
            finish("failed", "Fixture provider failure")
        else:
            complete(prompt)
    elif method == "turn/interrupt":
        assert params["turnId"] == active
        send(id=request_id, result={})
        finish("interrupted")
    else:
        raise AssertionError(method)
