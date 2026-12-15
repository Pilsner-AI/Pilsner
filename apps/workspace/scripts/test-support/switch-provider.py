"""Synthetic Codex and Pi RPC peers for provider switching."""
import json
from pathlib import Path
import sys
from uuid import uuid4

provider, directory, *args = sys.argv[1:]
root = Path(directory)
journal = root / "native.jsonl"


def emit(**frame):
    print(json.dumps(frame), flush=True)


def record(**frame):
    with journal.open("a", encoding="utf-8") as output:
        print(json.dumps({"provider": provider, **frame}), file=output)


def notice(method, **params):
    emit(jsonrpc="2.0", method=method, params={"threadId": session, **params})


if provider == "codex":
    assert args == ["app-server"], args
    session = None
    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        params = request.get("params", {})
        if method == "initialized":
            continue
        request_id = request["id"]
        if method == "initialize":
            result = {"userAgent": "codex/0.159.0"}
        elif method in ("thread/start", "thread/resume"):
            session = params.get("threadId") or "switch-codex-" + uuid4().hex
            record(method=method, session=session)
            result = {"thread": {"id": session}}
        elif method == "turn/start":
            assert params["threadId"] == session
            prompt = "".join(block["text"] for block in params["input"] if block["type"] == "text")
            record(method="prompt", session=session, prompt=prompt)
            turn = uuid4().hex
            emit(jsonrpc="2.0", id=request_id, result={"turn": {"id": turn}})
            notice("turn/started", turn={"id": turn})
            notice("item/completed", turnId=turn, item={
                "id": "fixture-command", "type": "commandExecution",
                "command": "raw-tool-sentinel", "aggregatedOutput": "raw-tool-output-sentinel",
            })
            notice("item/reasoning/textDelta", turnId=turn, delta="private-reasoning-sentinel")
            notice("item/agentMessage/delta", turnId=turn, delta="Codex fixture answer")
            notice("turn/completed", turn={"id": turn, "status": "completed"})
            continue
        else:
            raise AssertionError(request)
        emit(jsonrpc="2.0", id=request_id, result=result)
else:
    assert provider == "pi" and args[:2] == ["--mode", "rpc"], args
    resume = "--session" in args
    session = args[args.index("--session") + 1] if resume else str(root / ("pi-" + uuid4().hex + ".jsonl"))
    assert session.startswith(str(root) + "/pi-"), session
    record(method="resume" if resume else "start", session=session)
    for line in sys.stdin:
        request = json.loads(line)
        method = request["type"]
        record(method=method, session=session, **({"prompt": request["message"]} if method == "prompt" else {}))
        response = {"type": "response", "id": request["id"], "command": method, "success": True}
        if method == "get_state":
            response["data"] = {"sessionFile": session}
        emit(**response)
        if method == "prompt":
            hold = request["message"] == "Hold Pi before switching"
            emit(type="message_update", assistantMessageEvent={
                "type": "text_delta", "delta": "Pi fixture is holding" if hold else "Pi fixture answer",
            })
            if not hold:
                emit(type="agent_end", messages=[{"role": "assistant", "stopReason": "stop"}])
        if method == "abort":
            emit(type="agent_end", messages=[{"role": "assistant", "stopReason": "aborted"}])
