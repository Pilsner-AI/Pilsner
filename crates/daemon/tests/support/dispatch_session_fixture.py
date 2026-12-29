"""Synthetic Claude stream that publishes a session only after the test releases it."""

import json
from pathlib import Path
import sys
import time


def emit(frame):
    print(json.dumps(frame), flush=True)


def wait_for(name):
    deadline = time.monotonic() + 20
    while not Path(name).exists():
        assert time.monotonic() < deadline, f"missing fixture marker {name}"
        time.sleep(0.01)


request = json.loads(sys.stdin.readline())
if request["type"] == "control_request":
    assert request["request"]["subtype"] == "initialize"
    emit({"type": "control_response", "response": {
        "subtype": "success", "request_id": request["request_id"], "response": {},
    }})
    request = json.loads(sys.stdin.readline())
assert request["type"] == "user"
Path("fixture-prompt-ready").touch()
wait_for("fixture-emit-session")
emit({"type": "system", "subtype": "init", "session_id": "late-session"})
Path("fixture-session-sent").touch()
wait_for("fixture-complete-turn")
emit({"type": "result", "subtype": "success", "session_id": "late-session", "result": "Done"})
