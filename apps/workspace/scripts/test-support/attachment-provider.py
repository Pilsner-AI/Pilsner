"""Record synthetic Codex native requests; a single selected prompt waits for interruption."""
import base64
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
from uuid import uuid4

journal = Path(sys.argv[1])
held_prompt = sys.argv[2]
expected_png = base64.b64decode(sys.argv[3], validate=True)
assert expected_png.startswith(b"\x89PNG\r\n\x1a\n")
assert sys.argv[4:] == ["app-server"]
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
    images = []
    if method == "turn/start":
        for block in params["input"]:
            if block["type"] != "localImage":
                assert block["type"] == "text", block["type"]
                continue
            path = Path(block["path"])
            assert path.is_absolute()
            info = path.lstat()
            parent_mode = path.parent.stat().st_mode
            assert stat.S_ISREG(info.st_mode) and stat.S_IMODE(info.st_mode) == 0o600
            assert stat.S_IMODE(parent_mode) == 0o700
            image = path.read_bytes()
            assert image == expected_png
            images.append({"path": str(path), "size": len(image), "mode": stat.S_IMODE(info.st_mode),
                           "parentMode": stat.S_IMODE(parent_mode), "sha256": hashlib.sha256(image).hexdigest()})
    with journal.open("a", encoding="utf-8") as output:
        print(json.dumps({"method": method, "params": params, "images": images}), file=output)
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
        text = params["input"][0].get("text", "")
        if os.environ.get("PILSNER_TEST_MESSENGER") and text.startswith("handoff "):
            _, source, target, server, workspace = text.split()
            assert os.environ["PILSNER_AGENT_ID"] == source
            assert os.environ["PILSNER_WORKSPACE_ID"] == workspace
            assert os.environ["PILSNER_AGENT_SERVER_ID"] == server
            assert Path(os.environ["PILSNER_HOME"]) == journal.parent / "home"
            command = [os.environ["PILSNER_TEST_MESSENGER"], "--json", "send",
                       target, "Sent from inside the provider"]
            mismatch = subprocess.run(command, env={**os.environ, "PILSNER_AGENT_SERVER_ID": "other"},
                                      capture_output=True, timeout=10)
            assert mismatch.returncode != 0, "wrong-host handoff unexpectedly succeeded"
            assert not mismatch.stdout, "wrong-host handoff returned a delivery receipt"
            assert b"launch workspace belongs to a different host" in mismatch.stderr, mismatch.stderr
            accepted = subprocess.run(command, capture_output=True, check=True, timeout=10)
            assert json.loads(accepted.stdout)["accepted"]
        if any(block.get("text") == held_prompt for block in params["input"]):
            held_turn = turn
            event("item/agentMessage/delta", turnId=turn, delta="Fixture is holding this turn")
        else:
            event("item/agentMessage/delta", turnId=turn, delta="Fixture completed")
            event("turn/completed", turn={"id": turn, "status": "completed"})
        continue
    elif method == "turn/steer" and held_turn:
        assert params["threadId"] == thread and params["expectedTurnId"] == held_turn
        assert all(item["type"] == "text" for item in params["input"])
        emit({"id": request_id, "result": {"turnId": held_turn}})
        event("turn/completed", turn={"id": held_turn, "status": "completed"})
        held_turn = None
        continue
    elif method == "turn/interrupt":
        assert held_turn and params == {"threadId": thread, "turnId": held_turn}
        emit({"id": request_id, "result": {}})
        event("turn/completed", turn={"id": held_turn, "status": "interrupted"})
        held_turn = None
        continue
    else:
        emit({"id": request_id, "error": {"code": -32601, "message": "Unsupported method: " + method}})
        continue
    emit({"id": request_id, "result": result})
