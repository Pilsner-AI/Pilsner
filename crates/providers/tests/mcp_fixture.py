"""Synthetic Codex, Claude and ACP peers; no local provider or outbound connections."""
import json
import os
from pathlib import Path
import sys


def read():
    return json.loads(sys.stdin.readline())


def send(**frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)


def reply(request, **result):
    send(id=request["id"], result=result)


token = "fixture-bearer-http-mcp"
address = "https://fixture.invalid/mcp"
headers = {"Authorization": f"Bearer {token}", "X-Fixture": "test-header"}
assert all(token not in v for v in [*sys.argv, *os.environ.values()])
provider, scenario, *args = sys.argv[1:]
if provider == "claude":
    assert "--strict-mcp-config" in args and "--permission-prompt-tool=stdio" in args
    assert "--mcp-config" not in args and address not in str(args)
    assert ("--resume" in args) == (scenario == "resume")
    Path("spawned").touch()
    init = read()
    assert init["request"] == {"subtype": "initialize"}
    def control(request, result, status="success"):
        print(json.dumps({"type": "control_response", "response": {
            "request_id": request["request_id"], "subtype": status, "response": result,
        }}), flush=True)
    control(init, {})
    setup = read()
    assert setup["request_id"] != init["request_id"]
    assert setup["request"] == {"subtype": "mcp_set_servers", "servers": {
        "hub": {"type": "sse" if scenario == "sse" else "http", "url": address, "headers": headers},
        "local": {"type": "stdio", "command": "fixture-mcp-command", "args": ["hello"],
                  "env": {"DEMO": "fixture-value"}},
    }}
    Path("received").write_text("mcp_set_servers")
    print(f"private stderr diagnostic {token}", file=sys.stderr, flush=True)
    # A repeated successful initialize cannot release the prompt early.
    control(init, {})
    result = {"added": ["local", "hub"], "removed": [], "errors": {}}
    if scenario == "partial":
        result["errors"]["hub"] = f"private {token}"
    if scenario == "missing":
        result["added"] = ["hub"]
    if scenario == "duplicate":
        result["added"] = ["hub", "hub"]
    if scenario == "unconfirmed":
        result = {}
    control(setup, result, "error" if scenario == "reject" else "success")
    if scenario in ("reject", "partial", "missing", "duplicate", "unconfirmed"):
        if sys.stdin.readline():
            Path("unexpected-prompt").touch()
        sys.exit(0)
    assert read()["message"]["content"] == [{"type": "text", "text": "fixture prompt"}]
    send(type="system", subtype="init", session_id="native-session", mcp_servers=[{"name":"local"}])
    send(type="system", subtype="status", session_id="native-session", detail=f"credential {token}", url=address)
    send(type="result", subtype="success", session_id="native-session", is_error=False, result="ok")
    sys.exit(0)
assert args == (["app-server"] if provider == "codex" else [])
Path("spawned").touch()
initialize = read()
assert initialize["method"] == "initialize"
assert token not in json.dumps(initialize)
if provider == "codex":
    reply(initialize, userAgent="fixture")
    assert read()["method"] == "initialized"
else:
    capabilities = {"loadSession": scenario == "load",
                    "sessionCapabilities": {"resume": {}},
                    "mcpCapabilities": {"http": scenario != "no-http", "sse": scenario == "sse"}}
    if scenario == "unknown-http":
        capabilities.pop("mcpCapabilities")
    reply(initialize, protocolVersion=1, agentCapabilities=capabilities)
    if scenario in ("no-http", "unknown-http", "no-sse"):
        if sys.stdin.readline():
            Path("unexpected-session").touch()
            raise AssertionError("unsupported transport reached session open")
        sys.exit(0)

stdio = {"command": "fixture-mcp-command", "args": ["hello"], "env": {"DEMO": "fixture-value"}}
session = read()
params = session["params"]
if provider == "codex":
    assert session["method"] == ("thread/resume" if scenario == "resume" else "thread/start")
    assert params["config"] == {"mcp_servers": {
        "hub": {"url": address, "http_headers": headers}, "local": stdio,
    }}
else:
    assert session["method"] == {"resume": "session/resume", "load": "session/load"}.get(
        scenario, "session/new")
    kind = "sse" if scenario == "sse" else "http"
    assert params["mcpServers"] == [
        {"type": kind, "name": "hub", "url": address,
         "headers": [{"name": key, "value": value} for key, value in sorted(headers.items())]},
        {**stdio, "name": "local", "env": [{"name": "DEMO", "value": "fixture-value"}]},
    ]
Path("received").write_text(session["method"])
print(f"private stderr diagnostic {token}", file=sys.stderr, flush=True)
if scenario == "reject":
    send(id=session["id"], error={"code": -32602, "message": f"private setup failed: {token}"})
    sys.exit(0)

if provider == "codex":
    reply(session, thread={"id": "native-session"})
    prompt = read()
    assert prompt["method"] == "turn/start"
    reply(prompt, turn={"id": "native-turn"})
    send(method="mcpServer/startupStatus", params={"threadId": "native-session",
         "detail": f"credential {token}", "endpoint": address})
    send(method="turn/completed", params={"threadId": "native-session",
         "turn": {"id": "native-turn", "status": "completed"}})
else:
    reply(session, sessionId="native-session")
    prompt = read()
    assert prompt["method"] == "session/prompt"
    send(method="session/update", params={"sessionId": "native-session",
         "update": {"sessionUpdate": "tool_call", "title": f"credential {token}", "url": address}})
    reply(prompt, stopReason="end_turn")
