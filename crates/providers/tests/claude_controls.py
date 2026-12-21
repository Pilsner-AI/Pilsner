"""Synthetic Claude CLI for provider-process controls; no real Claude executable is used."""

import json
from pathlib import Path
import sys
import time

MODE = sys.argv[1]
PRIVATE = "claude-control-private"
SESSION = "claude-fixture"
JOURNAL = Path("claude-events.jsonl")
FLAGS = sys.argv[2:]
CALL = PRIVATE + "-tool-use"


def save(frame):
    with JOURNAL.open("a", encoding="utf-8") as stream:
        print(json.dumps(frame), file=stream, flush=True)


def read():
    line = sys.stdin.readline()
    if not line:
        save({"type": "eof"})
        return None
    frame = json.loads(line)
    save(frame)
    return frame


def emit(**frame):
    print(json.dumps(frame), flush=True)


def result(text):
    emit(type="result", subtype="success", session_id=SESSION, is_error=False, result=text)


def callback(ident, tool="Read", input_value=None):
    emit(type="control_request", request_id=ident, request={
        "subtype": "can_use_tool", "tool_name": tool, "tool_use_id": CALL + "-" + ident,
        "input": input_value or {"file_path": PRIVATE + "-path"},
    })


def settlement(ident, behavior):
    message = read()
    assert message is not None and message["type"] == "control_response"
    response = message["response"]
    assert response["subtype"] == "success" and response["request_id"] == ident
    assert response["response"]["behavior"] == behavior
    assert response["response"]["toolUseID"] == CALL + "-" + ident


def stream(event, parent=None):
    # The private test frames carry a different session marker as well.
    emit(type="stream_event", session_id=PRIVATE + "-session", parent_tool_use_id=parent, event=event)


def main():
    assert ("--permission-prompt-tool=stdio" in FLAGS) == (MODE != "one-shot")
    first = read()
    if MODE == "one-shot":
        assert first["type"] == "user"
        # Models a Claude subprocess which does not answer until it sees EOF.
        assert read() is None
        result("one shot")
        return
    assert first["type"] == "control_request" and first["request"]["subtype"] == "initialize"
    ident = first["request_id"]
    if MODE == "init-error":
        emit(type="control_response", response={"subtype": "error", "request_id": ident,
                                                "error": PRIVATE + "-init-error"})
        read()
        return
    if MODE == "init-mismatch":
        emit(type="control_response", response={"subtype": "success", "request_id": ident + "-stale",
                                                "response": {}})
        # Keep stdin open so proceeding before a matching result is observable.
        read()
        return
    emit(type="control_response", response={"subtype": "success", "request_id": ident, "response": {}})
    assert read()["type"] == "user"

    if MODE == "private-echo":
        private_input = {"questions": [{"header": "Topic", "question": PRIVATE + "-question",
                                        "options": [], "multiSelect": False}]}
        call = CALL + "-echo"
        tool = {"type": "tool_use", "id": call, "name": "AskUserQuestion", "input": private_input}
        stream({"type": "content_block_start", "index": 0, "content_block": tool})
        stream({"type": "content_block_delta", "index": 0, "delta": {
            "type": "input_json_delta", "partial_json": json.dumps(private_input),
        }})
        stream({"type": "content_block_delta", "index": 0, "delta": {
            "type": "text_delta", "text": PRIVATE + "-child",
        }}, parent=call)
        emit(type="assistant", session_id=PRIVATE + "-assistant-session", message={"content": [
            tool, {"type": "text", "text": PRIVATE + "-assistant"},
        ]})
        callback("echo", "AskUserQuestion", private_input)
        settlement("echo", "allow")
        emit(type="user", session_id=PRIVATE + "-user-session", message={"role": "user", "content": [{
            "type": "tool_result", "tool_use_id": call, "content": PRIVATE + "-answer",
        }]})
        result("ordinary reply")
    elif MODE == "permit-timeout":
        callback("withdrawable")
        callback("withdrawable")
        settlement("withdrawable", "deny")
        # The first response must have used the first callback. A repeated
        # native response would be read where the successor's decision belongs.
        callback("successor")
        settlement("successor", "deny")
        result("timeouts settled")
    elif MODE == "turn-cancel":
        callback("pending")
        callback("pending")
        line = read()
        if line is not None:
            response = line["response"]
            assert response["request_id"] == "pending" and response["response"]["behavior"] == "deny"
        # The host can terminate us before the denial is read. If there is
        # another readable frame before termination, let the journal expose it.
        while read() is not None:
            pass
    else:
        assert MODE == "turn-timeout"
        callback("pending")
        time.sleep(60)


if __name__ == "__main__":
    main()
