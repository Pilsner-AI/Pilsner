#!/usr/bin/env python3
"""Verify owner-only tool settings and their effect on a synthetic agent launch."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import uuid4

from daemon_password_journey import PasswordWire
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


PROVIDER = """import json, os, subprocess, sys
from pathlib import Path
def read():
    return json.loads(sys.stdin.readline())
def out(**frame):
    print(json.dumps({"jsonrpc":"2.0", **frame}), flush=True)
assert sys.argv[1:] == ["app-server"]
out(id=read()["id"], result={})
assert read()["method"] == "initialized"
start = read()
servers = start["params"]["config"]["mcp_servers"]
assert servers["pilsner"]["url"] == "https://custom.invalid/mcp"
server = servers["pilsner_1"]
assert server["args"] == ["--disable-schedules"]
assert set(server["env"]) == {"PILSNER_AGENT_ID", "PILSNER_WORKSPACE_ID",
    "PILSNER_AGENT_SERVER_ID", "PILSNER_HOME", "PILSNER_VOICE_TOOLS", "PILSNER_CLI"}
assert server["env"]["PILSNER_AGENT_ID"] == os.environ["PILSNER_AGENT_ID"]
requests = [
    {"id":1, "method":"initialize", "params":{"protocolVersion":"2025-06-18",
      "capabilities":{}, "clientInfo":{"name":"fixture","version":"1"}}},
    {"id":2, "method":"tools/list"},
    {"id":3, "method":"tools/call", "params":{"name":"list_schedules","arguments":{}}},
    {"id":4, "method":"tools/call", "params":{"name":"host_status","arguments":{}}},
]
result = subprocess.run([server["command"], *server["args"]], env={**os.environ, **server["env"]},
    input="".join(json.dumps({"jsonrpc":"2.0", **r}) + "\\n" for r in requests),
    text=True, capture_output=True, check=True, timeout=15)
_, listing, disabled, allowed = [json.loads(line) for line in result.stdout.splitlines()]
names = {tool["name"] for tool in listing["result"]["tools"]}
assert "list_schedules" not in names and "host_status" in names
assert "disabled" in disabled["error"]["message"]
assert allowed["result"].get("isError") is not True, allowed
Path("fixture-passed").touch()
out(id=start["id"], result={"thread":{"id":"fixture-thread"}})
turn = read()
out(id=turn["id"], result={"turn":{"id":"fixture-turn"}})
out(method="turn/completed", params={"threadId":"fixture-thread",
    "turn":{"id":"fixture-turn","status":"completed"}})
"""


def exercise(binary, root):
    home, workspace = root / "home", root / "workspace"
    home.mkdir(mode=0o700)
    workspace.mkdir()
    fixture = root / "provider.py"
    fixture.write_text(PROVIDER)
    config = home / "config.json"
    password = home / "password"
    password.write_text("isolated-fixture-password")
    password.chmod(0o600)
    config.write_text(json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(password),
        "providers": {"codex": {"command": sys.executable, "args": ["-B", str(fixture)], "probe": False}},
    }))
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2"}

    def rpc(method, args):
        reply = subprocess.run([binary, "--home", home, "--json", "rpc", method, json.dumps(args)],
                               cwd=root, env=env, capture_output=True, text=True, timeout=40, check=True)
        return json.loads(reply.stdout)

    def settings(wire, patch=None, *, failure=None):
        method = "get_daemon_config" if patch is None else "set_daemon_config"
        correlation = str(uuid4())
        wire.send(method + "_request", requestId=correlation,
                  **({"config": patch} if patch is not None else {}))
        reply = wire.receive("rpc_error" if failure else method + "_response", correlation)
        if failure:
            assert reply["code"] == failure, reply
        return reply.get("config")

    def owner(endpoint):
        token = (home / "runtime/local-credential").read_text()
        return Wire(endpoint["listen"], token, str(uuid4()))

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        with owner(endpoint) as wire:
            assert not settings(wire)["tools"]["enabled"]
            changed = settings(wire, {"tools": {"groups": {"schedules": False, "browser": True}}})
            assert changed["tools"]["groups"]["browser"] and not changed["browserTools"]["enabled"]
            assert changed["tools"]["unsupportedGroups"] == ["browser"]
            enabled = settings(wire, {"tools": {"enabled": True}})
            assert enabled["mcp"]["injectIntoAgents"] and not enabled["tools"]["groups"]["schedules"]
            before = config.read_bytes()
            settings(wire, {"tools": {"groups": {"unknown": True}}}, failure="invalid_request")
            settings(wire, {"tools": {"enabled": True}, "mcp": {"injectIntoAgents": False}},
                     failure="invalid_request")
            assert config.read_bytes() == before
        with PasswordWire(endpoint["listen"], password.read_text()) as other:
            settings(other, {"tools": {"enabled": False}}, failure="forbidden")
            assert config.read_bytes() == before
        ws = rpc("workspace.create", {"cwd": str(workspace)})
        agent = rpc("agent.create", {"workspaceId": ws["id"], "provider": "codex", "title": "Fixture",
                                     "mcpServers": {"pilsner": {"type": "http", "url": "https://custom.invalid/mcp"}}})
        rpc("agent.send", {"id": agent["id"], "prompt": "Run fixture"})
        import time
        deadline = time.monotonic() + 20
        while not (workspace / "fixture-passed").exists() and time.monotonic() < deadline:
            time.sleep(0.05)
        assert (workspace / "fixture-passed").exists(), "Bundled scoped MCP did not complete"
        endpoint = daemon.restart()
        with owner(endpoint) as wire:
            assert settings(wire)["tools"]["groups"] == enabled["tools"]["groups"]
            assert not settings(wire, {"mcp": {"injectIntoAgents": False}})["tools"]["enabled"]
            assert settings(wire)["tools"]["groups"] == enabled["tools"]["groups"]
    print("PASS: owner-only merge, durable tool preferences, scoped MCP launch, and disabled-group refusal")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-onboard-tools-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
