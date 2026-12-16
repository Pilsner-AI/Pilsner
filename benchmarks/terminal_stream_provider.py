"""Synthetic Codex app-server for the browser terminal stream benchmark."""

import json
import pathlib
import re
import signal
import sys
import time
import uuid


PERIOD_NS = 100_000_000
MAX_SECONDS = 180
MAX_FRAME = 1024 * 1024
SLOT = re.compile(r"(?<![A-Za-z0-9_])STREAM_SLOT_([01][0-9])(?![A-Za-z0-9_])")


def request(method):
    line = sys.stdin.buffer.readline(MAX_FRAME + 1)
    if not line or len(line) > MAX_FRAME:
        raise ValueError("Missing or oversized protocol frame")
    frame = json.loads(line)
    if frame["method"] != method:
        raise ValueError("Unexpected protocol method")
    return frame


def output(**frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}, separators=(",", ":")), flush=True)


def resolve(frame, result):
    output(id=frame["id"], result=result)


def wait_for_begin(root):
    while not (root / "begin").exists():
        if (root / "end").exists():
            raise ValueError("Benchmark ended before the begin gate")
        time.sleep(0.01)


def stream(root, slot, thread, turn):
    first = last = None
    count = 0
    tick = time.monotonic_ns()
    while not (root / "end").exists():
        now = time.monotonic_ns()
        if now < tick:
            time.sleep(min((tick - now) / 1_000_000_000, 0.01))
            continue
        output(
            method="item/agentMessage/delta",
            params={"threadId": thread, "turnId": turn, "delta": f"S{slot}:{count:05d};"},
        )
        if first is None:
            first = now
        last = now
        count += 1
        # Skip missed ticks instead of emitting a burst after a scheduler stall.
        tick += ((now - tick) // PERIOD_NS + 1) * PERIOD_NS
    return {"count": count, "firstNs": first, "lastNs": last}


def main():
    if len(sys.argv) != 3 or sys.argv[2] != "app-server":
        raise ValueError("Expected a fixture root and app-server")
    root = pathlib.Path(sys.argv[1])
    identity = uuid.uuid4().hex
    thread, turn = f"thread-{identity}", f"turn-{identity}"

    resolve(request("initialize"), {"userAgent": "pilsner-terminal-stream-fixture"})
    request("initialized")
    resolve(request("thread/start"), {"thread": {"id": thread}})
    start = request("turn/start")
    prompt = start["params"]["input"][0]["text"]
    slots = SLOT.findall(prompt)
    if len(slots) != 1:
        raise ValueError("Expected one benchmark slot in the prompt")
    slot = slots[0]
    resolve(start, {"turn": {"id": turn}})
    output(method="turn/started", params={"threadId": thread, "turn": {"id": turn}})
    (root / f"ready-{slot}").touch(exist_ok=False)
    wait_for_begin(root)
    metrics = stream(root, slot, thread, turn)
    # The host can release this process as soon as it sees turn/completed.
    temp = root / f".done-{slot}-{identity}.tmp"
    try:
        with temp.open("x", encoding="ascii") as file:
            json.dump(metrics, file)
        temp.replace(root / f"done-{slot}")
    finally:
        temp.unlink(missing_ok=True)
    output(
        method="turn/completed",
        params={"threadId": thread, "turn": {"id": turn, "status": "completed"}},
    )


def timeout(_signal, _frame):
    raise TimeoutError("Benchmark provider exceeded its deadline")


if __name__ == "__main__":
    signal.signal(signal.SIGALRM, timeout)
    signal.alarm(MAX_SECONDS)
    try:
        main()
    except (OSError, ValueError, TypeError, KeyError, IndexError):
        sys.exit("Synthetic benchmark provider failed")
    finally:
        signal.alarm(0)
