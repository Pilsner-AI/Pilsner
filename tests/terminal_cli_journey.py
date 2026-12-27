#!/usr/bin/env python3
"""Exercise workspace terminal commands using a disposable Linux PTY."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

from service_journey import eventually, stop_owned_worker

from cli_deadlines import cli_timeout


def exercise(cli, root):
    home = root / "home"
    workspace = root / "workspace"
    child = workspace / "child"
    home.mkdir(mode=0o700)
    child.mkdir(parents=True)
    config = {
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }
    (home / "config.json").write_text(json.dumps(config), encoding="utf-8")
    env = {key: val for key, val in os.environ.items() if key in {"PATH", "LANG", "TMPDIR"}}
    env.update(HOME=str(home), SHELL="/bin/sh", ENV=os.devnull, GIT_CONFIG_NOSYSTEM="1",
               GIT_CONFIG_GLOBAL=os.devnull)
    worker = home / "runtime" / "worker.json"
    endpoint = home / "runtime" / "endpoint.json"

    def call(*args, ok=True, extra_env=None):
        result = subprocess.run([cli, "--home", home, *args], cwd=workspace,
                                env=env | (extra_env or {}), text=True, capture_output=True,
                                timeout=cli_timeout(args, 30))
        assert (result.returncode == 0) == ok, (args, result.stderr, result.stdout)
        return result

    def data(*args):
        return json.loads(call("--json", *args).stdout)

    def fail(*args, code=None, extra_env=None):
        result = call("--json", *args, ok=False, extra_env=extra_env)
        if code is not None:
            assert json.loads(result.stderr)["error"]["code"] == code, result.stderr

    try:
        call("daemon", "start", extra_env={
            "PILSNER_DAEMON_PASSWORD": os.urandom(16).hex(), "PILSNER_PASSWORD": os.urandom(16).hex(),
            "PASEO_PASSWORD": os.urandom(16).hex(),
        })
        assert data("terminal", "ls") == []
        assert not worker.exists()
        first = data("--key", "terminal-first", "workspace", "create", str(workspace))["id"]
        alpha = data("terminal", "create", "--name", "Shared")
        assert alpha == {"id": alpha["id"], "name": "Shared", "workspaceId": first,
                         "cwd": str(workspace)}
        second = data("--key", "terminal-second", "workspace", "create", str(workspace))["id"]
        assert first != second
        fail("terminal", "create", "--cwd", str(workspace), "--name", "ambiguous",
             code="TERMINAL_CREATE_FAILED")
        fail("terminal", "create", "--workspace", "unknown", "--cwd", str(workspace),
             code="TERMINAL_CREATE_FAILED")
        fail("terminal", "create", "--workspace", first, "--cwd", "..", "--name", "escape",
             code="TERMINAL_CREATE_FAILED")
        beta = data("terminal", "create", "--workspace", second, "--cwd", "child", "--name", "Shared")
        assert beta["workspaceId"] == second and beta["cwd"] == str(child)
        assert data("terminal", "ls", "--workspace", first) == [alpha]
        assert data("terminal", "ls", "--workspace", second) == [beta]
        inherited = {"PILSNER_WORKSPACE_ID": first}
        assert json.loads(call("--json", "terminal", "ls", "--all", extra_env=inherited).stdout) == [alpha]
        fail("terminal", "kill", beta["id"], extra_env=inherited, code="TERMINAL_NOT_FOUND")
        fail("terminal", "capture", beta["id"], "--workspace", second, extra_env=inherited)
        fail("terminal", "list", extra_env=inherited)
        assert data("terminal", "ls", "--workspace", second) == [beta]
        assert data("terminal", "ls") == [alpha]
        assert data("terminal", "ls", "--cwd", str(child)) == [beta]
        assert {r["id"] for r in data("terminal", "ls", "--all")} == {alpha["id"], beta["id"]}
        assert call("-q", "terminal", "ls", "--workspace", first).stdout == alpha["id"] + "\n"
        fail("terminal", "ls", "--all", "--workspace", second)
        fail("terminal", "capture", "Shared", code="TERMINAL_AMBIGUOUS")
        fail("terminal", "capture", beta["id"], "--workspace", first, code="TERMINAL_NOT_FOUND")

        one = alpha["id"][:12]
        check = ("test -z \"${PILSNER_DAEMON_PASSWORD+x}${PILSNER_PASSWORD+x}${PASEO_PASSWORD+x}\""
                 " && printf '\\nPRIVATE-%s\\n' ENVIRONMENT")
        data("terminal", "send-keys", one, "-l", check, "--workspace", first)
        data("terminal", "send-keys", one, "Enter", "--workspace", first)
        eventually("shell receives no host or client password",
                   lambda: data("terminal", "capture", one, "-S"),
                   lambda value: "PRIVATE-ENVIRONMENT" in value["lines"])
        text = r"printf '\nCLI-ROW-ONE\nCLI-ROW-TWO\n'"
        assert data("terminal", "send-keys", "shared", "-l", text, "--workspace", first) == {
            "terminalId": alpha["id"], "keysSent": len(text)
        }
        assert json.loads(call("terminal", "send-keys", one, "Enter", "-o", "json").stdout) == {
            "terminalId": alpha["id"], "keysSent": 1
        }
        view = eventually("terminal output appears", lambda: data("terminal", "capture", one, "-S"),
                          lambda value: "CLI-ROW-TWO" in value["lines"])
        assert view["terminalId"] == alpha["id"]
        start = view["lines"].index("CLI-ROW-ONE")
        assert view["lines"][start + 1] == "CLI-ROW-TWO"
        options = ("--start", str(start), "--end", str(start + 1), "--ansi")
        raw = call("-q", "terminal", "capture", one, *options)
        assert raw.stdout == "CLI-ROW-ONE\nCLI-ROW-TWO\n"
        formatted = call("--format", "json", "terminal", "capture", one, *options)
        assert json.loads(formatted.stdout)["lines"] == ["CLI-ROW-ONE", "CLI-ROW-TWO"]
        assert call("terminal", "send-keys", one, "Enter").stdout == ""
        assert data("terminal", "kill", "Shared", "--workspace", second) == {
            "terminalId": beta["id"], "success": True}
        assert data("terminal", "ls", "--workspace", second) == []
        fail("terminal", "capture", beta["id"], "--workspace", second, code="TERMINAL_NOT_FOUND")

        unbound = data("terminal", "create", "--program", "/bin/sh", "--cwd", str(workspace))
        uid = unbound["id"]
        assert uid not in {row["id"] for row in data("terminal", "ls", "--all")}
        assert uid in {row["id"] for row in data("terminal", "list")}
        data("terminal", "input", uid, "echo legacy-output", "--enter")
        eventually("legacy shell output", lambda: data("terminal", "capture", uid),
                   lambda value: "legacy-output" in value["text"])
        assert "text" in data("terminal", "capture", uid, "--legacy")
        fail("terminal", "capture", uid, "--workspace", first, code="TERMINAL_NOT_FOUND")
        fail("terminal", "capture", uid, code="TERMINAL_NOT_FOUND",
             extra_env={"PILSNER_WORKSPACE_ID": first})
        data("terminal", "resize", uid, "20", "60")
        data("terminal", "close", uid)
        data("terminal", "kill", alpha["id"])
        assert data("terminal", "ls", "--all") == []
        call("-q", "daemon", "diagnostics", ok=False)
        print("PASS: workspace terminal CLI scopes, ambiguity, PTY keys/capture, and legacy commands")
    finally:
        try:
            if endpoint.exists():
                call("daemon", "stop")
        finally:
            stop_owned_worker(worker)
            eventually("worker removes its registration", worker.exists, lambda exists: not exists)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    args = parser.parse_args()
    if not args.cli.is_absolute():
        parser.error("binary path must be absolute")
    with tempfile.TemporaryDirectory(prefix="terminal-cli-") as directory:
        exercise(args.cli.resolve(strict=True), Path(directory))
