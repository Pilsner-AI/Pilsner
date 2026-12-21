#!/usr/bin/env python3
"""Verify supervised restart drains an owned shell and a trusted loopback service."""

import argparse
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from daemon_password_journey import ping
from daemon_restart_journey import RESTART, proc_identity
from daemon_shutdown_journey import refused
from mcp_voice_journey import Wire
from service_journey import eventually, local_body, stop_owned_worker


def exercise(binary, root):
    home, project = root / "home", root / "workspace"
    home.mkdir()
    project.mkdir()
    runtime = home / "runtime"
    endpoint_file = runtime / "endpoint.json"
    worker_file = runtime / "worker.json"
    credential_file = runtime / "local-credential"
    desired, observed = root / "desired", root / "observed"
    marker = uuid4().hex
    fixture = Path(__file__).resolve().with_name("service_fixture.py")
    (project / "pilsner.json").write_text(json.dumps({"scripts": {"web": {
        "type": "service",
        "command": shlex.join([sys.executable, "-B", str(fixture), str(root), marker]),
    }}}))
    desired.write_text("listen")
    config = {
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }
    config_file = home / "config.json"
    config_file.write_text(json.dumps(config))
    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "SHELL": "/bin/sh", "ENV": os.devnull,
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args],
                                cwd=project, env=env, stdin=subprocess.DEVNULL,
                                capture_output=True, text=True, timeout=70)
        assert result.returncode == 0, (args[:2], result.stderr)
        return json.loads(result.stdout)

    def read_json(path):
        try:
            return json.loads(path.read_bytes())
        except FileNotFoundError:
            return None

    def live(pid):
        identity = proc_identity(pid)
        assert identity is not None, f"Fixture process {pid} is not live"
        return identity

    def verify_exit(label, identity):
        eventually(f"the original {label} exits", lambda: proc_identity(identity[0]),
                   lambda current: current != identity)

    handoff = False
    owned = {}
    try:
        cli("daemon", "start")
        original = read_json(endpoint_file)
        owned["daemon"] = live(original["pid"])
        local = credential_file.read_text().strip()
        workspace = cli("workspace", "create", project)["id"]
        config["trustedWorkspaces"] = [workspace]
        config_file.write_text(json.dumps(config))
        assert cli("daemon", "reload")["reloaded"]

        shell_id = cli("terminal", "create", "--workspace", workspace, "--name", "Drain shell")["id"]

        def shell_pid(phase):
            prefix = f"drain-{marker}-{phase}:"
            command = "printf '\\n%s%s\\n' " + shlex.quote(prefix) + ' "$$"'
            cli("terminal", "send-keys", shell_id, "-l", command, "--workspace", workspace)
            cli("terminal", "send-keys", shell_id, "Enter", "--workspace", workspace)

            def captured_pid():
                for line in cli("terminal", "capture", shell_id, "-S")["lines"]:
                    if line.startswith(prefix) and line[len(prefix):].isdigit():
                        return int(line[len(prefix):])
                return None

            return eventually(f"the bound shell responds {phase}", captured_pid, bool)

        owned["shell"] = live(shell_pid("before"))
        cli("rpc", "script.start", json.dumps({"workspaceId": workspace, "scriptName": "web"}))

        def service():
            return next(row for row in cli("exec", workspace, "script.list")["scripts"]
                        if row["scriptName"] == "web")

        running = eventually("the trusted script service becomes healthy", service,
                             lambda row: row["lifecycle"] == "running" and row["health"] == "healthy")
        service_id, port = running["terminalId"], running["port"]
        assert service_id and service_id != shell_id and isinstance(port, int) and port > 0, running
        session = eventually("the service publishes its PID and port", lambda: read_json(observed), bool)
        assert (session["state"], session["port"]) == ("listen", port)
        owned["service"] = live(session["pid"])
        owned["worker"] = live(read_json(worker_file)["pid"])
        assert len(set(owned.values())) == len(owned)
        assert local_body(port) == marker

        legacy_id = cli("rpc", "terminal.create", json.dumps({
            "cwd": str(project), "program": "/bin/sh",
        }))["id"]

        def terminal_rows():
            return {row["id"]: row for row in cli("rpc", "terminal.list", "{}")}

        rows = terminal_rows()
        assert set(rows) == {shell_id, service_id, legacy_id}, rows
        assert rows[shell_id]["workspace"] == rows[service_id]["workspace"] == workspace, rows
        assert rows[legacy_id].get("workspace") is None, rows[legacy_id]
        owned["legacy terminal"] = live(rows[legacy_id]["pid"])
        client_id = str(uuid4())
        with Wire(original["listen"], local, client_id) as owner:
            handoff = True
            refused(owner, RESTART, "terminal_cleanup_unavailable", killTerminals=True)
            handoff = False
            assert read_json(endpoint_file) == original, "Refusal changed the daemon endpoint"
            assert cli("daemon", "status")["pid"] == owned["daemon"][0]
            assert live(read_json(worker_file)["pid"]) == owned["worker"], "Refusal changed the worker"
            assert live(shell_pid("after-refusal")) == owned["shell"], "Refusal changed the shell"
            after = service()
            fields = ("lifecycle", "health", "terminalId", "port")
            assert tuple(after[key] for key in fields) == tuple(running[key] for key in fields), after
            assert read_json(observed) == session and local_body(port) == marker, "Refusal changed the service"
            assert set(terminal_rows()) == {shell_id, service_id, legacy_id}
            for label, identity in owned.items():
                assert proc_identity(identity[0]) == identity, f"Refusal stopped the original {label}"
            print("PASS: the unbound terminal blocks the entire drain; the same socket, shell, and service respond.",
                  flush=True)

            cli("rpc", "terminal.close", json.dumps({"id": legacy_id}))
            assert set(terminal_rows()) == {shell_id, service_id}
            verify_exit("legacy terminal", owned["legacy terminal"])

            request_id = str(uuid4())
            handoff = True
            owner.send(RESTART, requestId=request_id, killTerminals=True)
            assert owner.receive("status", request_id, timeout=20) == {
                "status": "restart_requested", "clientId": client_id, "requestId": request_id,
            }
            assert not worker_file.exists(), "Restart acknowledged before the worker record was removed"

        replacement = eventually("the replacement daemon publishes its endpoint",
                                 lambda: read_json(endpoint_file),
                                 lambda row: row is not None and row["pid"] != original["pid"], timeout=60)
        handoff = False
        assert replacement["serverId"] == original["serverId"], "Restart changed the server ID"
        assert cli("daemon", "status")["pid"] == replacement["pid"]
        with Wire(replacement["listen"], credential_file.read_text().strip(), str(uuid4())) as owner:
            ping(owner)
            request_id = str(uuid4())
            owner.send("daemon.get_status.request", requestId=request_id)
            status = owner.receive("daemon.get_status.response", request_id, timeout=10)
            assert status["pid"] == replacement["pid"]
            assert status["terminalCleanupUnconfirmed"] == [], status
        for label, identity in owned.items():
            verify_exit(label, identity)
        assert local_body(port) is None, "The drained service's old HTTP listener still answers"
        assert cli("terminal", "ls", "--workspace", workspace) == [], "Stale workspace terminals remain"
        stopped = service()
        assert stopped["lifecycle"] == "stopped", stopped
        assert all(stopped[key] is None for key in ("terminalId", "port", "health", "exitCode")), stopped
        assert read_json(observed) == session, "The service ran again after restart"
        assert not worker_file.exists(), "The replacement daemon relaunched the worker"
    finally:
        try:
            # If verification fails in the handoff gap, let the replacement publish before stopping it.
            if handoff:
                deadline = time.monotonic() + 60
                while time.monotonic() < deadline:
                    endpoint = read_json(endpoint_file)
                    if endpoint is not None and endpoint["pid"] != original["pid"]:
                        break
                    time.sleep(.15)
            if endpoint_file.exists():
                cli("daemon", "stop", "--timeout", "55")
        finally:
            draft = desired.with_suffix(".tmp")
            draft.write_text("exit")
            draft.replace(desired)
            stop_owned_worker(worker_file)
            eventually("fixture worker removes its record", worker_file.exists, lambda exists: not exists)
            for label, identity in owned.items():
                verify_exit(label, identity)

    print("PASS: explicit restart preserves server ID and drains the shell, service, listener, and worker.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-service-drain-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve())
