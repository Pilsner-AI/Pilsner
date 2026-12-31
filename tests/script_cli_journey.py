#!/usr/bin/env python3
"""Exercise the real script CLI and its supervised loopback service."""

import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost
from service_journey import eventually, local_body, stop_owned_worker


def exercise(binary, root):
    home, project = root / "home", root / "shared checkout"
    home.mkdir(mode=0o700)
    project.mkdir()
    worker = home / "runtime" / "worker.json"
    desired = root / "desired"
    observed = root / "observed"
    desired.write_text("listen", encoding="utf-8")
    service_fixture = Path(__file__).resolve().with_name("service_fixture.py")
    command = "exec " + shlex.join([sys.executable, "-B", str(service_fixture), str(root)])
    command += ' "$PILSNER_WORKSPACE_ID"'
    (project / "paseo.json").write_text(json.dumps({"scripts": {
        "web": {"type": "service", "command": command},
        "check": {"type": "script", "command": "printf 'exact wait output\\n'; exit 17"},
    }}), encoding="utf-8")
    config = {
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }
    config_path = home / "config.json"
    config_path.write_text(json.dumps(config), encoding="utf-8")
    env = {
        "PATH": os.defpath,
        "HOME": str(home),
        "TMPDIR": str(root),
        "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
    }

    def cli(*args, cwd=root, human=False, fail=False):
        options = () if human else ("--json",)
        result = subprocess.run(
            [binary, "--home", home, *options, *args], cwd=cwd, env=env,
            capture_output=True, text=True, timeout=50,
        )
        if fail:
            assert result.returncode != 0, (args, result.stdout, result.stderr)
            return result.stderr + result.stdout
        assert result.returncode == 0, (args, result.stdout, result.stderr)
        return result.stdout if human else json.loads(result.stdout)

    def scripts(*args, **kwargs):
        return cli("script", *args, **kwargs)

    def inventory(*args, **kwargs):
        rows = scripts("ls", *args, **kwargs)
        assert isinstance(rows, list) and len(rows) == 2, rows
        by_name = {row["scriptName"]: row for row in rows}
        assert set(by_name) == {"check", "web"}, rows
        assert by_name["check"]["type"] == "script", rows
        return by_name["web"]

    def trust(*workspaces):
        config["trustedWorkspaces"] = list(workspaces)
        config_path.write_text(json.dumps(config), encoding="utf-8")
        assert cli("daemon", "reload")["reloaded"]

    first = None
    start_attempted = False
    try:
        with FixtureHost(binary, home, env) as daemon:
            daemon.start()
            try:
                first = cli("--key", "script-cli-first", "workspace", "create", project)["id"]
                initial = inventory(cwd=project)
                assert initial["type"] == "service" and initial["lifecycle"] == "stopped", initial
                assert initial["hostname"] == "127.0.0.1", initial
                assert all(initial[field] is None for field in (
                    "health", "port", "terminalId", "exitCode",
                )), initial
                assert inventory("--cwd", project) == initial
                assert inventory("--cwd", project.name) == initial
                assert scripts("ls", cwd=root, fail=True).strip()

                output = scripts("ls", "--cwd", project, human=True)
                assert all(text in output.lower() for text in ("web", "check", "stopped")), output
                denied = scripts("start", "web", cwd=project, fail=True)
                assert "trusted" in denied.lower(), denied
                assert not observed.exists() and not worker.exists()

                second = cli("--key", "script-cli-second", "workspace", "create", project)["id"]
                assert first != second
                for args in (("ls",), ("start", "web"), ("stop", "web")):
                    error = scripts(*args, "--cwd", project, fail=True).lower()
                    assert "multiple" in error or "ambiguous" in error, (args, error)
                assert not observed.exists() and not worker.exists()
                assert inventory("--workspace", first) == inventory("--workspace", second) == initial

                trust(first)
                denied = scripts("start", "web", "--workspace", second, fail=True)
                assert "trusted" in denied.lower(), denied
                assert not observed.exists() and not worker.exists()
                # The configured name is exact. Whitespace must not select another script.
                start_attempted = True
                scripts("start", " web ", "--workspace", first, fail=True)
                assert not observed.exists() and not worker.exists()
                started = scripts("start", "web", "--workspace", first)
                assert started["scriptName"] == "web" and started["lifecycle"] == "running", started
                assert started["terminalId"] and 0 < started["port"] <= 65535, started
                port = started["port"]
                waited = scripts("wait", "web", started["terminalId"], "--workspace", first,
                                 "--timeout-ms", "30")
                assert waited["result"] == {"status": "timeout"}, waited

                # An explicit workspace selects the job even when cwd is ambiguous.
                selected = ("--cwd", project, "--workspace", first)
                healthy = eventually("CLI service health", lambda: inventory(*selected),
                                     lambda row: row["health"] == "healthy", timeout=30)
                assert healthy["port"] == port and healthy["terminalId"] == started["terminalId"]
                assert local_body(port) == first
                table = scripts("list", *selected, human=True)
                assert f"http://localhost:{port}" in table and started["terminalId"] in table, table
                assert inventory("--workspace", second) == initial
                scripts("stop", "web", "--workspace", second, fail=True)
                assert inventory(*selected) == healthy and local_body(port) == first

                stopped = scripts("stop", "web", *selected)
                assert stopped["scriptName"] == "web" and stopped["lifecycle"] == "stopped", stopped
                assert stopped["terminalId"] == started["terminalId"], stopped
                assert stopped["health"] is None and stopped["port"] is None, stopped
                assert isinstance(stopped["exitCode"], int), stopped
                assert inventory(*selected) == stopped
                assert inventory("--workspace", second) == initial
                eventually("supervised listener shutdown", lambda: local_body(port),
                           lambda body: body is None)
                job = ("--key", "script-cli-exact-check", "script", "start", "check", "--workspace", first)
                check = cli(*job)
                terminal_id = check["terminalId"]
                result = scripts("wait", "check", terminal_id, "--workspace", first)
                assert result == {"workspaceId": first, "scriptName": "check", "terminalId": terminal_id,
                                  "result": {"status": "exited", "exitCode": 17}}, result
                assert cli(*job)["terminalId"] == terminal_id
                assert scripts("wait", "check", terminal_id, "--workspace", second)["result"] == {
                    "status": "unavailable", "reason": "notFound"}
                captured = cli("terminal", "capture", terminal_id, "--workspace", first, "--scrollback")
                assert "exact wait output" in captured["lines"], captured
                print("PASS: script CLI workspace selection, trust, isolation, listener lifecycle and exact results")
            finally:
                if start_attempted or observed.exists():
                    exit_request = desired.with_suffix(".tmp")
                    exit_request.write_text("exit", encoding="utf-8")
                    exit_request.replace(desired)
                    if first is not None and worker.exists():
                        subprocess.run(
                            [binary, "--home", home, "--json", "rpc", "script.stop",
                             json.dumps({"workspaceId": first, "scriptName": "web"})],
                            cwd=root, env=env, capture_output=True, timeout=20,
                        )
    finally:
        stop_owned_worker(worker)


if __name__ == "__main__":
    if len(sys.argv) != 2 or not Path(sys.argv[1]).is_absolute():
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-script-cli-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
