#!/usr/bin/env python3
"""Exercise the five terminal tools over stdio with a real supervised Linux PTY."""

import argparse
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

from service_journey import eventually, stop_owned_worker

from cli_deadlines import cli_timeout


FIELDS = {
    "list_terminals": ({"cwd", "all"}, set(), {"terminals"}),
    "create_terminal": ({"cwd", "name"}, set(), {"id", "name", "cwd"}),
    "kill_terminal": ({"terminalId"}, {"terminalId"}, {"success"}),
    "capture_terminal": (
        {"terminalId", "start", "end", "scrollback", "stripAnsi"},
        {"terminalId"}, {"terminalId", "lines", "totalLines"},
    ),
    "send_terminal_keys": ({"terminalId", "keys", "literal"}, {"terminalId", "keys"}, {"success"}),
}


def exercise(cli, mcp, root):
    home = root / "home"
    workspace = root / "workspace"
    child = workspace / "child"
    outside = root / "outside"
    home.mkdir(mode=0o700)
    child.mkdir(parents=True)
    outside.mkdir()
    (workspace / "escape").symlink_to(outside, target_is_directory=True)
    config = {
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }
    (home / "config.json").write_text(json.dumps(config), encoding="utf-8")
    env = {key: value for key, value in os.environ.items() if key in {"PATH", "LANG", "TMPDIR"}}
    env.update(HOME=str(home), SHELL="/bin/sh", ENV=os.devnull, GIT_CONFIG_NOSYSTEM="1",
               GIT_CONFIG_GLOBAL=os.devnull)
    record = home / "runtime" / "worker.json"
    endpoint = home / "runtime" / "endpoint.json"

    def command(*args):
        proc = subprocess.run([cli, "--home", home, "--json", *args], env=env,
                              text=True, capture_output=True, timeout=cli_timeout(args, 20))
        assert proc.returncode == 0, (args, proc.stderr)
        return json.loads(proc.stdout)

    def exchange(method, params, scope=None, protocol="2025-06-18"):
        requests = [
            {"id": 1, "method": "initialize", "params": {
                "protocolVersion": protocol, "capabilities": {},
                "clientInfo": {"name": "terminal-fixture", "version": "1"},
            }},
            {"method": "notifications/initialized"},
            {"id": 2, "method": method, "params": params},
        ]
        batch = "".join(json.dumps({"jsonrpc": "2.0", **request}) + "\n" for request in requests)
        args = [mcp, "--home", home, "--cli", cli]
        if scope is not None:
            args.extend(["--workspace-id", scope])
        proc = subprocess.run(args, input=batch, env=env, text=True, capture_output=True, timeout=20)
        assert proc.returncode == 0, proc.stderr
        replies = [json.loads(line) for line in proc.stdout.splitlines()]
        assert [reply["id"] for reply in replies] == [1, 2], replies
        assert replies[0]["result"]["protocolVersion"] == protocol
        return replies[1]

    def tool(name, /, scope=None, error=None, protocol="2025-06-18", **arguments):
        reply = exchange("tools/call", {"name": name, "arguments": arguments}, scope, protocol)
        if error == "input":
            assert reply.get("error", {}).get("code") == -32602, (name, reply)
            return
        result = reply["result"]
        if error == "tool":
            assert result["isError"] and "structuredContent" not in result, (name, result)
            return
        assert not result["isError"], (name, result)
        payload = json.loads(result["content"][0]["text"])
        assert set(payload) == FIELDS[name][2], payload
        if protocol == "2024-11-05":
            assert "structuredContent" not in result
        else:
            assert result["structuredContent"] == payload
        return payload

    def keys(scope, terminal, keys, **options):
        assert tool("send_terminal_keys", scope=scope, terminalId=terminal, keys=keys,
                    **options) == {"success": True}

    def run(scope, terminal, command):
        keys(scope, terminal, command, literal=True)
        keys(scope, terminal, "Enter")

    def capture(scope, terminal, **options):
        return tool("capture_terminal", scope=scope, terminalId=terminal, **options)

    try:
        original = command("daemon", "start")
        first = command("--key", "terminal-first", "workspace", "create", workspace)["id"]
        second = command("--key", "terminal-second", "workspace", "create", workspace)["id"]
        foreign = command("--key", "terminal-foreign", "workspace", "create", outside)["id"]
        assert len({first, second, foreign}) == 3
        registered = {entry["name"]: entry for entry in exchange("tools/list", {})["result"]["tools"]}
        for name, (inputs, required, outputs) in FIELDS.items():
            entry = registered[name]
            assert set(entry["inputSchema"]["properties"]) == inputs
            assert set(entry["inputSchema"]["required"]) == required
            assert entry["inputSchema"]["additionalProperties"] is False
            assert set(entry["outputSchema"]["required"]) == outputs

        for injected in ("program", "shell", "command", "workspaceId", "terminalId", "env"):
            tool("create_terminal", scope=first, error="input", **{injected: "/bin/false"})
        tool("create_terminal", error="input")
        tool("create_terminal", cwd=str(workspace), error="tool")  # two workspaces, one directory
        tool("create_terminal", scope=first, cwd="escape", error="tool")
        tool("create_terminal", scope=first, cwd="../outside", error="tool")
        tool("create_terminal", scope="ws_not_registered", cwd=str(workspace), error="tool")
        tool("list_terminals", all="true", error="input")
        tool("capture_terminal", terminalId="missing", start=1.5, error="input")
        tool("send_terminal_keys", terminalId="missing", keys="x" * 16385, error="input")
        for name in ("kill_terminal", "capture_terminal", "send_terminal_keys"):
            args = {"keys": "ignored"} if name == "send_terminal_keys" else {}
            tool(name, terminalId="missing", error="tool", **args)
        assert tool("list_terminals", all=True)["terminals"] == []
        assert not record.exists()

        a = tool("create_terminal", scope=first, name="  Named shell  ")
        b = tool("create_terminal", scope=second, cwd="child")
        c = tool("create_terminal", cwd=str(outside))
        assert a["name"] == "Named shell" and a["cwd"] == str(workspace)
        assert b["name"] == "Terminal 1" and b["cwd"] == str(child)
        assert c["cwd"] == str(outside)
        a_id, b_id, c_id = (terminal["id"] for terminal in (a, b, c))
        assert len({a_id, b_id, c_id}) == 3
        assert tool("list_terminals", scope=first)["terminals"] == [a]
        assert tool("list_terminals", scope=second)["terminals"] == []
        assert tool("list_terminals", scope=second, cwd="child")["terminals"] == [b]
        assert tool("list_terminals", scope=second, all=True)["terminals"] == [b]
        assert tool("list_terminals", scope=foreign, all=True)["terminals"] == [c]
        assert tool("list_terminals", cwd=str(workspace), protocol="2024-11-05")["terminals"] == [a]
        assert {t["id"] for t in tool("list_terminals", all=True)["terminals"]} == {a_id, b_id, c_id}

        tool("capture_terminal", scope=first, terminalId=b_id, error="tool")
        tool("send_terminal_keys", scope=first, terminalId=b_id, keys="exit", error="tool")
        tool("kill_terminal", scope=first, terminalId=b_id, error="tool")

        run(first, a_id, r"""printf '\033[31mFIRST-LINE\033[0m\n'; printf '%s\n' "$PWD"; i=0; while [ "$i" -lt 40 ]; do printf 'ROW-%02d\n' "$i"; i=$((i+1)); done""")
        view = eventually("scrollback reaches PTY", lambda: capture(first, a_id),
                          lambda data: "ROW-39" in data["lines"])
        lines = view["lines"]
        assert "FIRST-LINE" in lines and str(workspace) in lines and view["totalLines"] == len(lines) > 40
        assert lines.count("ROW-00") == 1 and lines.count("ROW-39") == 1
        assert capture(first, a_id, start=lines.index("ROW-01"), end=lines.index("ROW-02"))["lines"] == [
            "ROW-01", "ROW-02"
        ]
        assert capture(first, a_id, start=-3, end=-2)["lines"] == lines[-3:-1]
        assert capture(first, a_id, start=-1, end=-2)["lines"] == []
        assert capture(first, a_id, start=-1, end=0, scrollback=True, stripAnsi=False)["lines"] == lines[:1]

        key_bytes = b"Enter\x12\x1b[Z\x1b[1;7D\x1bOA\x1b[24;3~\r"
        (child / "keys.py").write_text(
            "import os, signal, sys, tty\n"
            "from pathlib import Path\n"
            "tty.setraw(0)\n"
            "os.write(1, b'\\x1b[?1h\\r\\nREADY-RAW\\r\\n')\n"
            "data = b''\n"
            "while len(data) < int(sys.argv[1]): data += os.read(0, 128)\n"
            "Path('received').write_bytes(data)\n"
            "signal.pause()\n",
            encoding="utf-8",
        )
        run(second, b_id, shlex.join(["exec", sys.executable, "-B", "keys.py", str(len(key_bytes))]))
        eventually("raw input mode", lambda: capture(second, b_id), lambda data: "READY-RAW" in data["lines"])
        keys(second, b_id, "Enter", literal=True)
        for key in ("C-r", "S-Tab", "C-M-Left", "Up", "M-F12", "Enter"):
            keys(second, b_id, key)
        received = child / "received"
        eventually("encoded keys written", lambda: received.read_bytes() if received.exists() else b"",
                   lambda payload: payload == key_bytes)

        restarted = command("daemon", "restart")
        assert restarted["serverId"] == original["serverId"] and restarted["pid"] != original["pid"]
        assert tool("list_terminals", scope=first)["terminals"] == [a]
        assert tool("list_terminals", scope=second, all=True)["terminals"] == [b]
        assert "ROW-39" in capture(first, a_id)["lines"]
        run(first, a_id, """awk 'BEGIN { for (i=0;i<5000;i++) printf("%065d\\n", i); print "LARGE-END" }'""")
        tail = eventually("large output reaches PTY", lambda: capture(first, a_id, start=-3),
                          lambda data: "LARGE-END" in data["lines"])
        assert tail["totalLines"] > 5000
        tool("capture_terminal", scope=first, terminalId=a_id, error="tool")
        tool("capture_terminal", scope=first, terminalId=b_id, error="tool")
        assert tool("kill_terminal", scope=second, terminalId=b_id) == {"success": True}
        assert tool("list_terminals", scope=second, all=True)["terminals"] == []
        tool("kill_terminal", scope=second, terminalId=b_id, error="tool")
        tool("capture_terminal", terminalId=b_id, error="tool")
        assert tool("kill_terminal", scope=first, terminalId=a_id) == {"success": True}
        assert tool("kill_terminal", scope=foreign, terminalId=c_id) == {"success": True}
        assert tool("list_terminals", all=True)["terminals"] == []
        print("PASS: MCP terminal schemas, workspace scope, PTY capture and keys, restart, and cleanup")
    finally:
        try:
            if endpoint.exists():
                command("daemon", "stop")
        finally:
            stop_owned_worker(record)
            eventually("worker removes its registration", record.exists, lambda exists: not exists)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("mcp", type=Path, nargs="?")
    args = parser.parse_args()
    if not args.cli.is_absolute() or (args.mcp and not args.mcp.is_absolute()):
        parser.error("binary paths must be absolute")
    binary = args.cli.resolve(strict=True)
    companion = args.mcp.resolve(strict=True) if args.mcp else binary.with_name("pilsner-mcp")
    assert companion.is_file(), "Build pilsner-mcp before running this fixture"
    with tempfile.TemporaryDirectory(prefix="pts-") as directory:
        exercise(binary, companion, Path(directory))
