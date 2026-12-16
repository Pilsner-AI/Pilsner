import json
import os
import sys

mode = os.environ["INSTRUCTION_FIXTURE_MODE"]
assert sys.argv[1:] == ["app-server"]


def emit(**frame):
    print(json.dumps(frame), flush=True)


def secret_error(frame):
    emit(id=frame["id"], error={"message": "configured text / extra text / unrelated config"})
    print("configured text / extra text / stderr only", file=sys.stderr, flush=True)


config_seen = False
for line in sys.stdin:
    frame = json.loads(line)
    method = frame["method"]
    params = frame["params"]
    if method == "initialized":
        continue
    if method == "initialize":
        emit(id=frame["id"], result={})
    elif method == "config/read":
        assert mode not in ("ordinary", "blank", "schema")
        assert not config_seen
        config_seen = True
        assert params == {"cwd": os.getcwd()}
        emit(method="configWarning", params={"message": "unrelated config"})
        if mode == "lookup-error":
            secret_error(frame)
        elif mode == "malformed":
            emit(id=frame["id"], result={"config": {"developer_instructions": ["configured text"]}})
        else:
            emit(id=frame["id"], result={"config": {
                "developer_instructions": "  configured text  ", "other": "unrelated config"
            }})
    elif method in ("thread/start", "thread/resume"):
        assert mode not in ("lookup-error", "malformed")
        assert config_seen == (mode not in ("ordinary", "blank", "schema"))
        assert method == ("thread/resume" if mode == "resume" else "thread/start")
        if mode == "resume":
            assert params["threadId"] == "session"
        else:
            assert "threadId" not in params
        assert params["approvalPolicy"] == "never"
        assert params["model"] == "model"
        assert params["serviceTier"] == "priority"
        if mode in ("ordinary", "blank", "schema"):
            assert "developerInstructions" not in params
        else:
            assert params["developerInstructions"] == "configured text\n\nextra text"
            emit(method="thread/started", params={"developerInstructions": params["developerInstructions"]})
        if mode == "thread-error":
            secret_error(frame)
        else:
            emit(id=frame["id"], result={"thread": {"id": "session"}})
    elif method == "turn/start":
        assert params["input"] == [{"type": "text", "text": "ordinary user prompt"}]
        assert "developerInstructions" not in params
        if mode == "schema":
            assert params["outputSchema"] == {
                "type": "object", "description": "schema is private",
                "properties": {
                    "items": {"type": "array", "items": {
                        "type": "object", "properties": {"name": {"type": "string"}},
                        "required": ["name"], "additionalProperties": False,
                    }},
                    "ok": {"type": "boolean"},
                },
                "required": ["ok", "items"], "additionalProperties": False,
            }
        else:
            assert "outputSchema" not in params
        assert params["collaborationMode"]["settings"]["developer_instructions"] is None
        emit(id=frame["id"], result={"turn": {"id": "turn"}})
        turn = {"id": "turn", "status": "completed"}
        if mode == "turn-error":
            turn["status"] = "failed"
            turn["error"] = {"message": "extra text"}
            emit(method="error", params={"message": "configured text"})
        emit(method="turn/completed", params={"threadId": "session", "turn": turn})
        break
    else:
        raise AssertionError(f"Unexpected method: {method}")
