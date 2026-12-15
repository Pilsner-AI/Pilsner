"""A synthetic Codex peer for the CLI prompt and wait journey."""
import json
from pathlib import Path
import stat
import sys
from uuid import uuid4

root = Path(sys.argv[1])
expected_image = (root / "image.png").read_bytes()
assert sys.argv[2:] == ["app-server"]
thread = "cli-prompt-fixture-thread"
active = None


def emit(**frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)


def event(method, **params):
    emit(method=method, params={"threadId": thread, **params})


def finish(status, reply=None):
    global active
    if reply:
        for chunk in ("Fixture ", reply):
            event("item/agentMessage/delta", turnId=active, delta=chunk)
    event("turn/completed", turn={"id": active, "status": status})
    active = None


for line in sys.stdin:
    request = json.loads(line)
    method = request.get("method")
    request_id = request.get("id")
    params = request.get("params", {})
    if method == "initialized":
        continue
    if method is None:
        assert request_id == 101 and request["result"]["decision"] == "decline"
        finish("completed", "permission denied")
    elif method == "initialize":
        emit(id=request_id, result={"userAgent": "codex/0.159.0"})
    elif method in ("thread/start", "thread/resume"):
        if method == "thread/resume":
            assert params["threadId"] == thread
        emit(id=request_id, result={"thread": {"id": thread}})
    elif method == "turn/start":
        assert params["threadId"] == thread
        blocks = params["input"]
        assert all(block["type"] in ("text", "localImage") for block in blocks)
        prompt = "".join(block["text"] for block in blocks if block["type"] == "text")
        images = []
        for block in blocks:
            if block["type"] == "localImage":
                path = Path(block["path"])
                assert path.is_absolute() and path != root / "image.png"
                mode = path.lstat().st_mode
                assert stat.S_ISREG(mode) and stat.S_IMODE(mode) == 0o600
                assert stat.S_IMODE(path.parent.stat().st_mode) == 0o700
                assert path.read_bytes() == expected_image
                images.append(str(path))
        with (root / "native.jsonl").open("a", encoding="utf-8") as output:
            print(json.dumps({"prompt": prompt, "images": images}), file=output)
        active = uuid4().hex
        emit(id=request_id, result={"turn": {"id": active}})
        event("turn/started", turn={"id": active})
        if prompt == "Hold for CLI timeout":
            event("item/agentMessage/delta", turnId=active, delta="Fixture is holding")
        elif prompt == "Fail privately":
            event("turn/completed", turn={"id": active, "status": "failed",
                  "error": {"message": "private synthetic provider details"}})
            active = None
        elif prompt == "Ask for fixture permission":
            emit(id=101, method="item/commandExecution/requestApproval", params={
                "threadId": thread, "turnId": active, "itemId": "fixture-item",
                "command": "echo fixture", "reason": "Synthetic permission",
            })
        else:
            finish("completed", "completed")
    elif method == "turn/interrupt":
        assert active and params["turnId"] == active
        emit(id=request_id, result={})
        finish("interrupted")
    else:
        raise AssertionError(method)
