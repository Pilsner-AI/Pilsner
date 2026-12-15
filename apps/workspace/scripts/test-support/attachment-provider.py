"""Record synthetic Codex native requests; a single selected prompt waits for interruption."""
import json
from pathlib import Path
import sys
from uuid import uuid4

journal = Path(sys.argv[1])
held_prompt = sys.argv[2]
assert sys.argv[3:] == ["app-server"]
thread = "attachment-fixture-thread"
held_turn = None


def emit(frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)


def event(method, **params):
    emit({"method": method, "params": {"threadId": thread, **params}})


for line in sys.stdin:
    request = json.loads(line)
    method, params = request["method"], request.get("params", {})
    if method == "initialized":
        continue
    with journal.open("a", encoding="utf-8") as output:
        print(json.dumps({"method": method, "params": params}), file=output)
    request_id = request["id"]
    if method == "initialize":
        result = {"userAgent": "codex/0.159.0"}
    elif method in ("thread/start", "thread/resume"):
        if method == "thread/resume":
            assert params["threadId"] == thread
        result = {"thread": {"id": thread}}
    elif method == "turn/start":
        assert params["threadId"] == thread
        turn = uuid4().hex
        emit({"id": request_id, "result": {"turn": {"id": turn}}})
        event("turn/started", turn={"id": turn})
        if params["input"][0].get("text") == held_prompt:
            held_turn = turn
            event("item/agentMessage/delta", turnId=turn, delta="Fixture is holding this turn")
        else:
            event("item/agentMessage/delta", turnId=turn, delta="Fixture completed")
            event("turn/completed", turn={"id": turn, "status": "completed"})
        continue
    elif method == "turn/interrupt":
        assert held_turn and params == {"threadId": thread, "turnId": held_turn}
        emit({"id": request_id, "result": {}})
        event("turn/completed", turn={"id": held_turn, "status": "interrupted"})
        held_turn = None
        continue
    else:
        # Record any attempted steer even though this fixture declines it.
        emit({"id": request_id, "error": {"code": -32601, "message": "Unsupported method: " + method}})
        continue
    emit({"id": request_id, "result": result})
