"""Synthetic Codex peer for the benchmark. Writes only numeric turn timestamps."""
import json
from pathlib import Path
import struct
import re
import sys
import time
from uuid import uuid4

assert len(sys.argv) == 3 and sys.argv[2] == "app-server"
audit = Path(sys.argv[1])
row = struct.Struct("!QQQ")
thread = "soak-" + uuid4().hex


def emit(**frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)


def event(method, **params):
    emit(method=method, params={"threadId": thread, **params})


for line in sys.stdin:
    request = json.loads(line)
    method = request["method"]
    request_id = request.get("id")
    params = request.get("params", {})
    if method == "initialized":
        continue
    if method == "initialize":
        emit(id=request_id, result={"userAgent": "codex/0.159.0"})
    elif method in ("thread/start", "thread/resume"):
        if method == "thread/resume":
            thread = params["threadId"]
            assert re.fullmatch(r"soak-[0-9a-f]{32}", thread)
        emit(id=request_id, result={"thread": {"id": thread}})
    elif method == "turn/start":
        assert params["threadId"] == thread
        blocks = params["input"]
        assert len(blocks) == 1 and blocks[0]["type"] == "text"
        worker, sequence = re.fullmatch(r"soak ([0-9]+) ([0-9]+)", blocks[0]["text"]).groups()
        entered = time.monotonic_ns()
        turn = uuid4().hex
        emit(id=request_id, result={"turn": {"id": turn}})
        event("turn/started", turn={"id": turn})
        for delta in ("Synthetic ", "turn ", "verified"):
            event("item/agentMessage/delta", turnId=turn, delta=delta)
            time.sleep(0.01)
        finished = time.monotonic_ns()
        with (audit / f"{int(worker)}.timings").open("ab", buffering=0) as ledger:
            assert ledger.write(row.pack(int(sequence), entered, finished)) == row.size
        event("turn/completed", turn={"id": turn, "status": "completed"})
    else:
        raise AssertionError("unexpected synthetic provider method")
