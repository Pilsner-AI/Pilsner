"""A disposable Codex app-server peer that presents separate child threads."""
import json
import sys
from uuid import uuid4

assert sys.argv[1:] == ["app-server"]
root = None
child = None


def emit(**frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)


def event(method, thread, **fields):
    emit(method=method, params={"threadId": thread, **fields})


for line in sys.stdin:
    request = json.loads(line)
    method = request["method"]
    identifier = request.get("id")
    args = request.get("params", {})
    if method == "initialized":
        continue
    if method == "initialize":
        emit(id=identifier, result={"userAgent": "codex/0.159.0"})
    elif method in ("thread/start", "thread/resume"):
        root = args.get("threadId") or str(uuid4())
        emit(id=identifier, result={"thread": {"id": root}})
    elif method == "turn/start":
        assert args["threadId"] == root
        prompt = args["input"][0]["text"]
        turn = str(uuid4())
        emit(id=identifier, result={"turn": {"id": turn}})
        event("turn/started", root, turn={"id": turn})
        if prompt in ("Discover children", "Isolated parent"):
            child = f"{root}-child"
            related = [child] + ([f"{root}-other"] if prompt == "Discover children" else [])
            event("item/completed", root, turnId=turn, item={
                "type": "collabAgentToolCall", "tool": "spawnAgent", "id": f"{root}-tool",
                "receiverThreadIds": related, "senderThreadId": root,
            })
            if len(related) == 2:
                turn_id = f"{turn}-other"
                event("turn/started", related[1], turn={"id": turn_id})
                event("item/agentMessage/delta", related[1], turnId=turn_id,
                      itemId=f"{turn_id}-message", delta="Other-child-only")
                event("turn/completed", related[1], turn={"id": turn_id, "status": "completed"})
        elif prompt == "Child after release":
            # A resumed app-server is a new process. Replay the original spawn
            # binding before delivering another turn for this child.
            child = f"{root}-child"
            event("item/completed", root, turnId=turn, item={
                "type": "collabAgentToolCall", "tool": "spawnAgent", "id": f"{root}-tool",
                "receiverThreadIds": [child], "senderThreadId": root,
            })
        else:
            raise AssertionError("unknown scenario")
        for idx, text in enumerate(
            ("Child-alpha", "Child-beta", "Child-gamma") if prompt == "Discover children"
            else ("Child-after-release",) if prompt == "Child after release" else ("Foreign-child-only",)
        ):
            turn_id = f"{turn}-child-{idx}"
            event("turn/started", child, turn={"id": turn_id})
            event("item/agentMessage/delta", child, turnId=turn_id,
                  itemId=f"{turn_id}-message", delta=text)
            event("turn/completed", child, turn={"id": turn_id, "status": "completed"})
        event("item/agentMessage/delta", root, turnId=turn, itemId=f"{turn}-parent", delta="Parent-only")
        event("turn/completed", root, turn={"id": turn, "status": "completed"})
    else:
        raise AssertionError("unknown method")
