#!/usr/bin/env python3
"""Verify the workspace script tools against the real MCP, CLI and terminal worker."""

import argparse
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

from service_journey import eventually, stop_owned_worker

TOOLS = {
    "list_workspace_scripts": ["workspaceId"],
    "start_workspace_script": ["workspaceId", "scriptName"],
    "stop_workspace_script": ["workspaceId", "scriptName"],
}


def exercise(cli, mcp, root, *, skip_removed_definition):
    home = root / "home"
    project = root / "shared workspace"
    home.mkdir(mode=0o700)
    project.mkdir()
    marker = project / "started"
    shell = 'printf "%s" "$PILSNER_WORKSPACE_ID" > started; exec '
    shell += shlex.join([sys.executable, "-B", "-m", "http.server", "--bind", "127.0.0.1"])
    shell += ' "$PORT"'
    workspace_config = project / "paseo.json"
    scripts = {
        "web": {"type": "service", "command": shell},
        "finish": {"type": "script", "command": "exit 7"},
    }

    def write_scripts():
        workspace_config.write_text(json.dumps({"scripts": scripts}), encoding="utf-8")

    write_scripts()

    config = {
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }
    config_path = home / "config.json"
    config_path.write_text(json.dumps(config), encoding="utf-8")
    env = {key: value for key, value in os.environ.items() if key in {"PATH", "LANG", "TMPDIR"}}
    env.update(HOME=str(home), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

    def command(*args):
        proc = subprocess.run([cli, "--home", home, "--json", *args], env=env,
                              capture_output=True, text=True, timeout=20)
        assert proc.returncode == 0, (args, proc.stderr)
        return json.loads(proc.stdout)

    def set_trust(*workspaces):
        config["trustedWorkspaces"] = list(workspaces)
        config_path.write_text(json.dumps(config), encoding="utf-8")
        assert command("daemon", "reload")["reloaded"]

    def exchange(method, params, *, protocol="2025-06-18", workspace_context=None):
        requests = [
            {"id": 1, "method": "initialize", "params": {
                "protocolVersion": protocol, "capabilities": {},
                "clientInfo": {"name": "script-fixture", "version": "1"},
            }},
            {"method": "notifications/initialized"},
            {"id": 2, "method": method, "params": params},
        ]
        batch = "".join(json.dumps({"jsonrpc": "2.0", **request}) + "\n"
                        for request in requests)
        args = [mcp, "--home", home, "--cli", cli]
        if workspace_context:
            args.extend(["--workspace-id", workspace_context])
        proc = subprocess.run(args, input=batch, env=env, capture_output=True,
                              text=True, timeout=20)
        assert proc.returncode == 0, proc.stderr
        replies = [json.loads(line) for line in proc.stdout.splitlines()]
        assert [reply["id"] for reply in replies] == [1, 2], replies
        assert replies[0]["result"]["protocolVersion"] == protocol
        return replies[1]

    def call(name, arguments, **options):
        return exchange("tools/call", {"name": name, "arguments": arguments}, **options)

    def tool(name, /, *, error=None, **arguments):
        reply = call(name, arguments)
        if error == "input":
            assert reply.get("error", {}).get("code") == -32602, (name, arguments, reply)
            return
        data = reply["result"]
        if error == "tool":
            assert data["isError"] and "structuredContent" not in data, (name, arguments, reply)
            return
        assert not data["isError"], (name, arguments, reply)
        payload = data["structuredContent"]
        assert set(payload) == ({"scripts"} if name == "list_workspace_scripts" else {"script"})
        assert json.loads(data["content"][0]["text"]) == payload
        return payload

    def listing(workspace):
        rows = tool("list_workspace_scripts", workspaceId=workspace)["scripts"]
        assert {row["scriptName"] for row in rows} == {"web", "finish"}, rows
        return {row["scriptName"]: row for row in rows}

    endpoint = home / "runtime" / "endpoint.json"
    active = False
    first = None
    worker = home / "runtime" / "worker.json"
    try:
        original = command("daemon", "start")
        active = True
        first = command("--key", "script-first", "workspace", "create", project)["id"]
        second = command("--key", "script-second", "workspace", "create", project)["id"]
        archived = command("--key", "script-archived", "workspace", "create", project)["id"]
        assert len({first, second, archived}) == 3
        command("workspace", "archive", archived)
        definitions = {tool["name"]: tool for tool in exchange("tools/list", {})["result"]["tools"]}
        for name, fields in TOOLS.items():
            definition = definitions[name]
            assert set(definition["inputSchema"]["required"]) == set(fields)
            assert set(definition["inputSchema"]["properties"]) == set(fields)
            assert definition["inputSchema"]["additionalProperties"] is False
            assert definition["outputSchema"]["required"] == [
                "scripts" if name == "list_workspace_scripts" else "script"
            ]
        assert call("list_workspace_scripts", {}, workspace_context=first)["error"]["code"] == -32602
        legacy = call("list_workspace_scripts", {"workspaceId": first},
                      protocol="2024-11-05")["result"]
        assert "structuredContent" not in legacy
        assert set(json.loads(legacy["content"][0]["text"])) == {"scripts"}

        for name in TOOLS:
            args = {} if name == "list_workspace_scripts" else {"scriptName": "web"}
            tool(name, workspaceId=archived, error="tool", **args)
            tool(name, workspaceId="ws_missing", error="tool", **args)
        tool("list_workspace_scripts", workspaceId=42, error="input")
        tool("start_workspace_script", workspaceId=first, error="input")
        tool("start_workspace_script", workspaceId=first, scriptName=" \t", error="input")
        tool("start_workspace_script", workspaceId=first, scriptName="web",
             command="echo unexpected", error="input")

        before = listing(first)
        assert before["web"] == {
            "scriptName": "web", "type": "service", "hostname": "127.0.0.1",
            "port": None, "lifecycle": "stopped", "health": None,
            "exitCode": None, "terminalId": None,
        }
        assert before["finish"]["type"] == "script"
        tool("start_workspace_script", workspaceId=first, scriptName="web", error="tool")
        assert not marker.exists() and not worker.exists()
        assert listing(first) == before

        set_trust(first, second)
        tool("start_workspace_script", workspaceId=first, scriptName="missing", error="tool")
        started = tool("start_workspace_script", workspaceId=first, scriptName="web")["script"]
        assert started["scriptName"] == "web" and started["lifecycle"] == "running", started
        assert started["terminalId"] and 0 < started["port"] <= 65535, started
        healthy = eventually("loopback service health", lambda: listing(first)["web"],
                             lambda row: row["health"] == "healthy")
        assert marker.read_text(encoding="utf-8") == first
        assert (healthy["terminalId"], healthy["port"]) == (started["terminalId"], started["port"])
        assert listing(second) == before
        tool("start_workspace_script", workspaceId=first, scriptName="web", error="tool")
        tool("stop_workspace_script", workspaceId=second, scriptName="web", error="tool")
        assert listing(first)["web"] == healthy

        restarted = command("daemon", "restart")
        assert restarted["serverId"] == original["serverId"] and restarted["pid"] != original["pid"]
        recovered = eventually("service health after restart", lambda: listing(first)["web"],
                               lambda row: row["health"] == "healthy")
        assert recovered == healthy, recovered
        set_trust()
        stopped = tool("stop_workspace_script", workspaceId=first, scriptName="web")["script"]
        assert stopped["lifecycle"] == "stopped" and stopped["terminalId"] == started["terminalId"]
        assert stopped["health"] is None and stopped["port"] is None
        assert isinstance(stopped["exitCode"], int), stopped
        assert listing(first)["web"] == stopped
        tool("stop_workspace_script", workspaceId=first, scriptName="missing", error="tool")
        tool("start_workspace_script", workspaceId=first, scriptName="web", error="tool")
        assert listing(second) == before

        set_trust(first)
        finished = tool("start_workspace_script", workspaceId=first, scriptName="finish")["script"]
        assert finished["scriptName"] == "finish" and finished["terminalId"], finished
        exited = eventually("natural script exit", lambda: listing(first)["finish"],
                            lambda row: row["lifecycle"] == "stopped")
        assert exited["exitCode"] == 7 and exited["terminalId"] == finished["terminalId"], exited
        assert listing(second) == before
        if not skip_removed_definition:
            relaunched = tool("start_workspace_script", workspaceId=first, scriptName="web")["script"]
            assert relaunched["lifecycle"] == "running"
            del scripts["web"]
            write_scripts()
            still_running = listing(first)["web"]
            assert still_running["lifecycle"] == "running"
            assert still_running["terminalId"] == relaunched["terminalId"]
            removed = tool("stop_workspace_script", workspaceId=first, scriptName="web")["script"]
            assert removed["scriptName"] == "web" and removed["type"] == "service", removed
            assert removed["lifecycle"] == "stopped", removed
            assert removed["terminalId"] == still_running["terminalId"], removed
            assert isinstance(removed["exitCode"], int), removed
            rows = tool("list_workspace_scripts", workspaceId=first)["scripts"]
            assert [row["scriptName"] for row in rows] == ["finish"], rows

        print("PASS: MCP script inventory, trust, workspace isolation, supervised start/stop, and exit")
        if skip_removed_definition:
            print("SKIP: stop after script definition removal (pre-fix daemon)")
    finally:
        try:
            if active or endpoint.exists():
                try:
                    if first and worker.exists():
                        args = json.dumps({"workspaceId": first, "scriptName": "web"})
                        subprocess.run([cli, "--home", home, "--json", "rpc", "script.stop", args],
                                       env=env, capture_output=True, timeout=20)
                finally:
                    command("daemon", "stop")
        finally:
            stop_owned_worker(worker)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("mcp", type=Path, nargs="?")
    parser.add_argument("--skip-removed-definition", action="store_true",
                        help="use only when testing with a daemon built before the removal fix")
    args = parser.parse_args()
    if not args.cli.is_absolute() or (args.mcp and not args.mcp.is_absolute()):
        parser.error("binary paths must be absolute")
    binary = args.cli.resolve(strict=True)
    companion = args.mcp.resolve(strict=True) if args.mcp else binary.with_name("pilsner-mcp")
    assert companion.is_file(), "Build pilsner-mcp before running this fixture"
    with tempfile.TemporaryDirectory(prefix="pilsner-mcp-scripts-") as directory:
        exercise(binary, companion, Path(directory), skip_removed_definition=args.skip_removed_definition)
