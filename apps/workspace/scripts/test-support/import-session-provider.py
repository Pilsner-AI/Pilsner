#!/usr/bin/env python3
"""A disposable Codex peer for the graphical session import test."""
import json
import os
from pathlib import Path
import sys
import time

root = Path(sys.argv[1])
primary = "fixture-import-primary"
secondary = "fixture-import-secondary"
shared = "fixture-import-shared"
cwd = str(root / "checkout")

for line in sys.stdin:
    request = json.loads(line)
    method = request["method"]
    params = request.get("params", {})
    with (root / "provider-calls").open("a") as log:
        print(json.dumps({"method": method, "params": params}), file=log)
    if method == "initialized":
        continue
    if method == "initialize":
        result = {"userAgent": "codex/0.159.0"}
    elif method == "thread/list":
        if "cwd" in params:
            assert params["cwd"] == cwd == os.getcwd(), params
        else:
            assert os.getcwd() in {cwd, str(root / "other")}
        now = int(time.time())
        result = {"data": [
            {"id": primary, "cwd": cwd, "name": "Scoped import fixture", "updatedAt": now},
            {"id": secondary, "cwd": cwd, "name": "Another local session", "updatedAt": now - 1},
            {"id": shared, "cwd": cwd, "name": "Shared directory session", "updatedAt": now - 2},
            {"id": "fixture-other-directory", "cwd": str(root / "other"),
             "name": "Other checkout session", "updatedAt": now + 1},
            {"id": "fixture-private", "cwd": str(root / "unregistered"),
             "name": "Private fixture", "updatedAt": now + 2},
        ], "nextCursor": None}
    elif method == "thread/read":
        thread_id = params["threadId"]
        assert thread_id in {primary, secondary, shared} and os.getcwd() == cwd, params
        thread = {"id": thread_id, "cwd": cwd, "status": {"type": "idle"}}
        user, assistant = (
            ("Find the saved browser fixture", "The imported browser fixture is here.")
            if thread_id == primary else
            ("Find the new workspace fixture", "This transcript belongs to the new workspace.")
            if thread_id == secondary else
            ("Find the shared directory fixture", "This transcript is in the selected workspace.")
        )
        if params["includeTurns"]:
            thread["turns"] = [{
                "id": "fixture-turn",
                "status": "completed",
                "items": [
                    {"type": "userMessage", "id": "fixture-user",
                     "content": [{"type": "text", "text": user}]},
                    {"type": "agentMessage", "id": "fixture-assistant",
                     "text": assistant},
                ],
            }]
        result = {"thread": thread}
    else:
        raise AssertionError(f"Unexpected provider method: {method}")
    print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)
