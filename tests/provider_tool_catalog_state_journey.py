#!/usr/bin/env python3
"""Read and execute the scoped MCP catalog from an isolated provider launch."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost


def provider(name):
    assert sys.argv[3:] == ["app-server"]

    def read():
        return json.loads(sys.stdin.readline())

    def send(**frame):
        print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)

    init = read()
    assert init["method"] == "initialize"
    send(id=init["id"], result={})
    assert read()["method"] == "initialized"
    start = read()
    assert start["method"] == "thread/start"
    servers = start["params"]["config"]["mcp_servers"]
    assert servers["explicit"]["url"] == "https://custom.invalid/mcp"
    server = servers["pilsner"]
    assert server["args"] == {
        "base": ["--disable-tool=list_agents"],
        "forked": [],
        "isolated": ["--disable-provider-catalog"],
    }[name], server["args"]
    requests = [
        {"method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "fixture", "version": "1"},
        }},
        {"method": "tools/list"},
        {"method": "tools/call", "params": {"name": "list_agents", "arguments": {}}},
        {"method": "tools/call", "params": {"name": "host_status", "arguments": {}}},
    ]
    mcp = subprocess.run(
        [server["command"], *server["args"]], env=os.environ | server["env"],
        input="".join(json.dumps({"jsonrpc": "2.0", "id": i, **req}) + "\n"
                      for i, req in enumerate(requests)),
        text=True, capture_output=True, check=True, timeout=20,
    )
    _, listing, agents, status = map(json.loads, mcp.stdout.splitlines())
    names = {tool["name"] for tool in listing["result"]["tools"]}
    assert ("list_agents" in names) == (name == "forked"), names
    assert ("host_status" in names) == (name != "isolated"), names
    for response, admitted in [(agents, name == "forked"), (status, name != "isolated")]:
        if admitted:
            assert not response["result"].get("isError"), response
        else:
            assert response["error"]["message"] == "tool is disabled", response
    Path(f"catalog-{name}").write_text(name)
    send(id=start["id"], result={"thread": {"id": "fixture-catalog-thread"}})
    turn = read()
    assert turn["method"] == "turn/start"
    send(id=turn["id"], result={"turn": {"id": "fixture-catalog-turn"}})
    send(method="turn/completed", params={"threadId": "fixture-catalog-thread",
                                         "turn": {"id": "fixture-catalog-turn", "status": "completed"}})


def exercise(binary, root):
    home, cwd = root / "home", root / "checkout"
    home.mkdir(mode=0o700)
    cwd.mkdir()
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}

    def settings(role, policy):
        return {"adapter": "codex", "command": sys.executable, "probe": False,
                "args": ["-B", str(Path(__file__).resolve()), "--provider", role],
                **({"paseoTools": policy} if policy is not None else {})}

    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "tools": {"enabled": True},
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "opencode", "pi", "omp")},
            "codex": settings("base", {"disabledTools": ["list_agents", "speak"]}),
            "forked": settings("forked", None),
            "isolated": settings("isolated", {"enabled": False}),
        },
    }))

    def cli(*parts):
        output = subprocess.run([binary, "--home", home, "--json", *parts], env=env, cwd=cwd,
                                text=True, capture_output=True, timeout=45, check=True)
        return json.loads(output.stdout)

    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
        workspace = cli("workspace", "create", cwd)["id"]
        for name, role in [("codex", "base"), ("forked", "forked"), ("isolated", "isolated")]:
            agent = cli("rpc", "agent.create", json.dumps({"workspaceId": workspace, "provider": name,
                "mcpServers": {"explicit": {"type": "http", "url": "https://custom.invalid/mcp"}}}))["id"]
            if role == "isolated":
                daemon.restart()
            cli("send", agent, "read the fixture MCP catalog")
            assert cli("wait", agent, "--timeout", "25s")["status"] == "idle"
            assert (cwd / f"catalog-{role}").read_text() == role
    print("PASS: exact provider catalog policy, selective list and call refusal, preserved explicit MCP, restart")


if __name__ == "__main__":
    if sys.argv[1] == "--provider":
        provider(sys.argv[2])
    else:
        with tempfile.TemporaryDirectory(prefix="pilsner-provider-tool-catalog-") as temp:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(temp))
