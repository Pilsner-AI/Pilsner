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
step = home / "step-output.json"
step = json.loads(step.read_text()) if step.exists() else None
record = {"id": agent, "workspaceId": ws, "status": "idle", "archived": False,
          "provider": "fixture", "model": None, "sessionId": "synthetic-session"}
if args == ["workspace", "inspect", "--", ws]:
    override = home / "workspace-cwd"
    cwd = override.read_text() if override.exists() else str(home)
    output = {"id": ws, "projectId": "synthetic", "name": "fixture", "cwd": cwd,
              "kind": "directory", "archived": (home / "archived").exists(),
              "background": False}
elif (home / "trigger-chat-tool").exists() and args[0] == "run":
    from urllib.request import Request, urlopen

    run = (home / "trigger-chat-tool").read_text()
    cap = json.loads(os.environ["PILSNER_INTERNAL_HUB_TRIGGER_MCP"])
    assert args == ["run", "--no-wait", "--workspace", ws, "--provider", "fixture",
                    "--hub-trigger-mcp", "--", f"test\n\nHub execution ID: {run}"]

    def rpc(method, call_id, **params):
        req = Request(cap["url"], data=json.dumps({
            "jsonrpc": "2.0", "id": call_id, "method": method, "params": params,
        }).encode(), headers={"Content-Type": "application/json",
                              "Authorization": "Bearer " + cap["token"]})
        with urlopen(req, timeout=5) as response:
            return json.load(response)["result"]

    names = [tool["name"] for tool in rpc("tools/list", 1)["tools"]]
    assert names == ["finish_execution", "slack_post"]
    result = rpc("tools/call", 2, name="slack_post", arguments={
        "executionId": run, "channel": "C123", "content": "synthetic connector report",
    })
    assert result["structuredContent"]["state"] == "ready"
    assert not rpc("tools/call", 3, name="finish_execution",
                   arguments={"executionId": run}).get("isError")
    output = record
elif step is not None and args[0] == "run":
    if step.get("trackCreate"):
        with (home / "create-attempts").open("a") as log:
            print("create", file=log)
    assert args[:6] == ["run", "--no-wait", "--workspace", ws, "--provider", "fixture"]
    if step["schema"] is not None:
        assert args[6] == "--hub-output-schema-json"
        assert json.loads(args[7]) == step["schema"]
        args = args[:6] + args[8:]
    assert args[6:] == ["--", "test"]
    receipt = home / "create-receipt"
    if receipt.exists():
        assert receipt.read_text() == key
    else:
        receipt.write_text(key)
        if step["loseCreate"]:
            sys.exit(1)
    output = record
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
    if step is not None:
        events = step["events"]
    if (home / "send-receipt").exists():
        events += [("user_message", {"clientMessageId": msg2}), ("failed", {})]
    output = [{"agentId": agent, "seq": n, "kind": kind, "data": data, "at": "fixture"}
              for n, (kind, data) in enumerate(events, 1) if n > int(args[3])]
else:
    sys.exit(2)
print(json.dumps(output))
