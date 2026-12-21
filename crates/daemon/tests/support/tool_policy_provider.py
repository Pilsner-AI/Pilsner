"""Codex fixture that records approval decisions without doing any work."""
import json
import sys
from pathlib import Path
from uuid import uuid4

started, log = map(Path, sys.argv[1:3])
assert sys.argv[3:] == ["app-server"]
started.touch()
thread = "fixture-thread"
turn = callback = None


def send(**fields):
    print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)


for line in sys.stdin:
    request = json.loads(line)
    match request.get("method"):
        case "initialize":
            send(id=request["id"], result={"userAgent": "codex/0.159.0"})
        case "initialized":
            pass
        case "thread/start" | "thread/resume":
            send(id=request["id"], result={"thread": {"id": thread}})
        case "turn/start":
            assert callback is None
            turn = uuid4().hex
            callback = uuid4().hex
            send(id=request["id"], result={"turn": {"id": turn}})
            send(method="turn/started", params={"threadId": thread, "turn": {"id": turn}})
            send(id=callback, method="item/commandExecution/requestApproval",
                 params={"threadId": thread, "turnId": turn, "itemId": callback,
                         "command": "synthetic-command-never-executed"})
        case None:
            assert request["id"] == callback
            decision = request["result"]["decision"]
            assert decision in ("accept", "decline")
            with log.open("a") as out:
                print(decision, file=out)
            callback = None
            send(method="turn/completed", params={
                "threadId": thread, "turn": {"id": turn, "status": "completed"},
            })
        case unexpected:
            raise AssertionError(unexpected)
