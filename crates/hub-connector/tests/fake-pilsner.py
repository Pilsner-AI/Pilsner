#!/usr/bin/env python3
import json
import os
from pathlib import Path
import sys

assert "PILSNER_HOST" not in os.environ
assert "PILSNER_HUB_WORKER_TOKEN" not in os.environ
assert sys.argv[1] == "--home" and sys.argv[3] == "--json"
home = Path(sys.argv[2])
args = sys.argv[4:]
key = None
if args[0] == "--key":
    key = args[1]
    args = args[2:]
ws = "wsp_" + "1" * 32
agent = "agt_" + "2" * 32
msg1 = "msg_" + "3" * 32
msg2 = "msg_" + "4" * 32
record = {"id": agent, "workspaceId": ws, "status": "idle", "archived": False,
          "provider": "fixture", "model": None, "sessionId": "synthetic-session"}
if args == ["workspace", "inspect", "--", ws]:
    override = home / "workspace-cwd"
    cwd = override.read_text() if override.exists() else str(home)
    output = {"id": ws, "projectId": "synthetic", "name": "fixture", "cwd": cwd,
              "kind": "directory", "archived": (home / "archived").exists(),
              "background": False}
elif args == ["run", "--no-wait", "--workspace", ws, "--provider", "fixture", "--", "test"]:
    (home / "create-receipt").write_text(key)
    output = record
elif args == ["agent", "inspect", agent]:
    output = record
elif args == ["send", agent, "--", "test"]:
    receipt = home / "send-receipt"
    if not receipt.exists():
        receipt.write_text(key)
        sys.exit(1)
    assert receipt.read_text() == key
    output = {"messageId": msg2, "accepted": True}
elif args[:3] == ["logs", agent, "--after"]:
    events = [("user_message", {"clientMessageId": msg1}), ("completed", {})]
    if (home / "send-receipt").exists():
        events += [("user_message", {"clientMessageId": msg2}), ("failed", {})]
    output = [{"agentId": agent, "seq": n, "kind": kind, "data": data, "at": "fixture"}
              for n, (kind, data) in enumerate(events, 1) if n > int(args[3])]
else:
    sys.exit(2)
print(json.dumps(output))
