"""Synthetic Codex app-server for the provider options contract."""
import json
from pathlib import Path
import sys

root = Path(sys.argv[1])
model = "options-fixture"
thread = "options-fixture-thread"
journal = root / "calls.jsonl"
if sys.argv[2:] == ["--version"]:
    print("codex-cli 0.159.0")
    raise SystemExit(0)
assert sys.argv[2:] == ["app-server"]


def emit(frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)


def record(method, params):
    with journal.open("a", encoding="utf-8") as log:
        print(json.dumps({"method": method, "params": params}), file=log)


for line in sys.stdin:
    req = json.loads(line)
    method = req["method"]
    params = req.get("params", {})
    if "id" not in req:
        assert method == "initialized"
        continue
    record(method, params)
    if method == "initialize":
        result = {"userAgent": "codex/0.159.0"}
    elif method == "model/list":
        result = {"data": [{
            "id": model, "model": model, "displayName": "Options Fixture", "isDefault": True,
            "defaultReasoningEffort": "medium",
            "supportedReasoningEfforts": [{"reasoningEffort": "medium", "description": "Medium"}],
            "serviceTiers": [{"id": "priority", "name": "Fast", "description": "Faster"}],
        }]}
    elif method == "collaborationMode/list":
        result = {"data": [
            {"name": name, "mode": mode, "model": None, "reasoningEffort": None}
            for name, mode in (("Default", "default"), ("Plan", "plan"))
        ]}
    elif method == "skills/list":
        result = {"data": [{
            "cwd": cwd,
            "skills": [{
                "name": "fixture-review", "description": "Review fixture changes",
                "shortDescription": "Review changes", "path": str(Path(cwd) / "SKILL.md"),
                "scope": "repo", "enabled": True,
            }],
            "errors": [],
        } for cwd in params["cwds"]]}
    elif method == "config/read":
        result = {"config": {"model": model, "model_reasoning_effort": "medium"}}
    elif method in ("thread/start", "thread/resume"):
        if method == "thread/resume":
            assert params["threadId"] == thread
        result = {"thread": {"id": thread}, "model": model}
    elif method == "turn/start":
        assert params["threadId"] == thread and params["model"] == model
        count = sum(row["method"] == "turn/start"
                    for row in map(json.loads, journal.read_text().splitlines()))
        turn = f"turn-{count}"
        prompt = params["input"][0]["text"]
        emit({"id": req["id"], "result": {"turn": {"id": turn}}})
        emit({"method": "turn/started", "params": {"threadId": thread, "turn": {"id": turn}}})
        emit({"method": "item/agentMessage/delta",
              "params": {"threadId": thread, "turnId": turn, "delta": "Fixture: " + prompt}})
        emit({"method": "turn/completed",
              "params": {"threadId": thread, "turn": {"id": turn, "status": "completed"}}})
        continue
    else:
        emit({"id": req["id"], "error": {"code": -32601, "message": "Unsupported fixture method: " + method}})
        continue
    emit({"id": req["id"], "result": result})
