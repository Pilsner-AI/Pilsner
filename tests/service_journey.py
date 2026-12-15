#!/usr/bin/env python3
"""Exercise service health through the real authenticated CLI and isolated PTY."""
import http.client
import json
import os
from pathlib import Path
import shlex
import signal
import subprocess
import sys
import tempfile
import time
import uuid

from cli_deadlines import cli_timeout


def eventually(label, read, accepted, timeout=15):
    deadline = time.monotonic() + timeout
    while True:
        value = read()
        if accepted(value):
            return value
        if time.monotonic() >= deadline:
            raise AssertionError(f"{label}: last observed {value!r}")
        time.sleep(.15)


def local_body(port):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=.5)
    try:
        connection.request("GET", "/")
        response = connection.getresponse()
        assert response.status == 200
        return response.read().decode("ascii")
    except OSError:
        return None
    finally:
        connection.close()


def stop_owned_worker(record):
    if not record.exists():
        return
    pid = json.loads(record.read_text())["pid"]
    cmdline = Path("/proc") / str(pid) / "cmdline"
    try:
        if os.fsencode(record) in cmdline.read_bytes().split(b"\0"):
            os.kill(pid, signal.SIGTERM)
    except (FileNotFoundError, ProcessLookupError):
        pass


def journey(binary, fixture):
    with tempfile.TemporaryDirectory(prefix="pilsner-service-") as directory:
        root = Path(directory).resolve()
        home = root / "home"
        project = root / "project"
        home.mkdir(mode=0o700)
        project.mkdir()
        env = {key: value for key, value in os.environ.items()
               if key in {"PATH", "SYSTEMROOT", "TMPDIR", "LANG", "TERM"}}
        env["HOME"] = str(home)
        token = uuid.uuid4().hex
        desired = root / "desired"
        observed = root / "observed"

        def command(value):
            draft = desired.with_suffix(".tmp")
            draft.write_text(value)
            draft.replace(desired)

        def state():
            return json.loads(observed.read_text()) if observed.exists() else {}

        config = {
            "listen": "127.0.0.1:0",
            "providers": {name: {"disabled": True, "probe": False}
                          for name in ["claude", "codex", "copilot", "omp", "opencode", "pi"]},
        }
        config_file = home / "config.json"
        config_file.write_text(json.dumps(config))
        (project / "pilsner.json").write_text(json.dumps({"scripts": {"web": {
            "type": "service",
            "command": shlex.join([sys.executable, "-B", str(fixture), str(root), token]),
        }}}))
        command("listen")

        def run(*args, fail=False):
            result = subprocess.run([binary, "--home", home, "--json", *args],
                                    env=env, timeout=cli_timeout(args, 10), capture_output=True, text=True)
            if fail:
                assert result.returncode != 0, args
                return result.stderr
            assert result.returncode == 0, (args, result.stderr)
            return json.loads(result.stdout)

        active = False
        arguments = None
        try:
            original = run("daemon", "start")
            active = True
            workspace = run("workspace", "create", str(project))["id"]
            arguments = json.dumps({"workspaceId": workspace, "scriptName": "web"})

            def inventory():
                result = run("exec", workspace, "script.list")
                return next(row for row in result["scripts"] if row["scriptName"] == "web")

            assert "trusted" in run("rpc", "script.start", arguments, fail=True)
            assert not observed.exists()
            config["trustedWorkspaces"] = [workspace]
            config_file.write_text(json.dumps(config))
            assert run("daemon", "reload")["reloaded"]

            run("rpc", "script.start", arguments)
            healthy = eventually("service health", inventory, lambda row: row["health"] == "healthy")
            assert healthy["lifecycle"] == "running"
            terminal = healthy["terminalId"]
            port = healthy["port"]
            assert terminal and isinstance(port, int) and port > 0, healthy
            session = eventually("fixture listener", state, lambda row: row.get("state") == "listen")
            assert session["port"] == port
            assert local_body(port) == token

            stats = run("daemon", "diagnostics")
            worker = stats["terminalWorker"]
            assert worker["runningScripts"] == worker["runningServices"] == 1
            for private in (workspace, terminal, token, str(root)):
                assert private not in json.dumps(stats)
            restarted = run("daemon", "restart")
            assert restarted["pid"] != original["pid"]
            assert restarted["serverId"] == original["serverId"]
            recovered = eventually("health after restart", inventory, lambda row: row["health"] == "healthy")
            assert (recovered["terminalId"], recovered["port"]) == (terminal, port), recovered
            assert state() == session
            assert local_body(port) == token

            command("pause")
            paused = eventually("fixture closes listener", state, lambda row: row.get("state") == "pause")
            assert paused["pid"] == session["pid"]
            assert local_body(port) is None
            unhealthy = eventually("unhealthy running service", inventory, lambda row: row["health"] == "unhealthy")
            assert unhealthy["lifecycle"] == "running"
            assert (unhealthy["terminalId"], unhealthy["port"], unhealthy["exitCode"]) == (terminal, port, None)

            command("listen")
            eventually("fixture relistens", state, lambda row: row.get("state") == "listen")
            recovered = eventually("health after relisten", inventory, lambda row: row["health"] == "healthy")
            assert (recovered["terminalId"], recovered["port"]) == (terminal, port)
            assert state() == session
            assert local_body(port) == token

            command("exit")
            stopped = eventually("natural service exit", inventory, lambda row: row["lifecycle"] == "stopped")
            assert (stopped["health"], stopped["port"], stopped["exitCode"]) == (None, None, 7), stopped
            exited = run("daemon", "diagnostics")["terminalWorker"]
            assert exited["runningScripts"] == exited["runningServices"] == 0
            print("PASS: trusted loopback service survived daemon restart, recovered listener health, and reported exit.")
        finally:
            command("exit")
            if active:
                try:
                    if arguments is not None:
                        subprocess.run([binary, "--home", home, "--json", "rpc", "script.stop", arguments],
                                       env=env, timeout=10, capture_output=True)
                    run("daemon", "stop")
                finally:
                    stop_owned_worker(home / "runtime" / "worker.json")


if __name__ == "__main__":
    if len(sys.argv) != 2 or not Path(sys.argv[1]).is_absolute():
        raise SystemExit("usage: python3 -B tests/service_journey.py /absolute/path/to/pilsner")
    journey(Path(sys.argv[1]).resolve(), Path(__file__).resolve().with_name("service_fixture.py"))
