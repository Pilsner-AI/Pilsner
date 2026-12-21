#!/usr/bin/env python3
"""Verify supervised graphical and CLI lifecycle modes with real terminals."""

import argparse
import fcntl
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import time
from uuid import uuid4

from daemon_password_journey import PasswordWire, ping
from daemon_shutdown_journey import foreground, refused
from mcp_voice_journey import Wire
from service_journey import eventually, stop_owned_worker


RESTART = "restart_server_request"
SHUTDOWN = "shutdown_server_request"
FEATURE = "pilsnerRestartKeepTerminals"


def proc_identity(pid):
    try:
        # Fields after comm start with state; field 22 is the creation time.
        fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    except (FileNotFoundError, ProcessLookupError):
        return None
    return (pid, fields[19]) if fields[0] not in ("Z", "X") else None


def exercise(binary, root, sdk):
    home, workspace = root / "home", root / "workspace"
    home.mkdir()
    workspace.mkdir()
    config_file = home / "config.json"
    lifecycle_lock = home / "runtime/lifecycle.lock"
    endpoint_file = home / "runtime/endpoint.json"
    credential_file = home / "runtime/local-credential"
    worker_file = home / "runtime/worker.json"
    password = "fixture-restart-" + uuid4().hex
    password_file = home / "password"
    password_file.write_text(password + "\n")
    config_file.write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "passwordFile": str(password_file),
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }))
    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "SHELL": "/bin/sh", "ENV": os.devnull,
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    def cli(*args, view=False, error=None):
        format_flags = ("--format", "json") if view else ("--json",)
        call = subprocess.run([binary, "--home", home, *format_flags, *args],
                              cwd=workspace, env=env, stdin=subprocess.DEVNULL,
                              capture_output=True, timeout=70)
        if error is not None:
            assert call.returncode != 0 and not call.stdout, f"Fixture command {args[:2]} should refuse"
            assert json.loads(call.stderr)["error"]["code"] == error
            return None
        assert call.returncode == 0, (
            f"Fixture command {args[:2]} returned {call.returncode}"
        )
        return json.loads(call.stdout)

    def read_endpoint():
        try:
            return json.loads(endpoint_file.read_bytes())
        except FileNotFoundError:
            return None

    def token():
        return credential_file.read_text().strip()

    with foreground(binary, home, env) as (host, endpoint, local):
        with Wire(endpoint["listen"], local, str(uuid4())) as owner:
            assert owner.server_info["features"].get(FEATURE) is not True
            assert owner.server_info["features"].get("terminalsSurviveRestart") is not True
            refused(owner, RESTART, "unsupported")
            refused(owner, RESTART, "unsupported", killTerminals=True)
            refused(owner, SHUTDOWN, "unsupported")
            refused(owner, SHUTDOWN, "unsupported", keepTerminals=False)
            assert host.child.poll() is None
    assert not endpoint_file.exists()

    waiting_for = None
    try:
        cli("daemon", "start")
        endpoint = read_endpoint()
        assert endpoint is not None
        local = token()
        server = endpoint["serverId"]
        assert cli("daemon", "status")["pid"] == endpoint["pid"]
        workspace_id = cli("workspace", "create", workspace)["id"]
        terminal = cli("terminal", "create", "--workspace", workspace_id, "--name", "Restart fixture")
        terminal_id = terminal["id"]
        worker_pid = json.loads(worker_file.read_text())["pid"]
        marker = "restart-fixture-" + uuid4().hex

        def shell(text, target=None):
            target = terminal_id if target is None else target
            cli("terminal", "send-keys", target, "-l", text, "--workspace", workspace_id)
            cli("terminal", "send-keys", target, "Enter", "--workspace", workspace_id)

        def printed(phase):
            shell(r"""printf '\n%s:%s\n' "$PILSNER_RESTART_SENTINEL" """ + str(phase))
            return eventually("the existing shell prints its sentinel",
                              lambda: cli("terminal", "capture", terminal_id, "-S")["lines"],
                              lambda lines: marker + ":" + str(phase) in lines)

        shell("PILSNER_RESTART_SENTINEL=" + marker)
        printed(0)

        def replace_config(data):
            # Keep the saved configuration private even while injecting a fault.
            with tempfile.NamedTemporaryFile(dir=home, delete=False) as tmp:
                path = Path(tmp.name)
                try:
                    tmp.write(data)
                    tmp.flush()
                    os.replace(path, config_file)
                finally:
                    path.unlink(missing_ok=True)

        def verify_unchanged(phase):
            assert read_endpoint() == endpoint, "A refused restart changed the endpoint"
            assert token() == local, "A refused restart changed the local credential"
            assert cli("daemon", "status")["pid"] == endpoint["pid"]
            assert json.loads(worker_file.read_text())["pid"] == worker_pid
            assert cli("terminal", "ls", "--workspace", workspace_id) == [terminal]
            assert marker + ":0" in printed(phase), "The existing shell lost its scrollback"

        def verify_replacement(old, old_token, phase=None):
            new = eventually("new daemon publishes its endpoint", read_endpoint,
                             lambda row: row is not None and row["pid"] != old["pid"], timeout=60)
            fresh = token()
            assert new["serverId"] == server, "Server identity changed across restart"
            assert fresh and fresh != old_token, "Local credential did not rotate"
            assert cli("daemon", "status")["pid"] == new["pid"]
            with Wire(new["listen"], fresh, str(uuid4())) as owner:
                assert owner.server_info["features"].get(FEATURE) is True
                assert owner.server_info["features"].get("terminalsSurviveRestart") is True
                ping(owner)
                if phase is None:
                    request_id = str(uuid4())
                    owner.send("daemon.get_status.request", requestId=request_id)
                    status = owner.receive("daemon.get_status.response", request_id, timeout=10)
                    assert status["pid"] == new["pid"]
                    assert status["terminalCleanupUnconfirmed"] == []
            assert any(row["id"] == workspace_id and Path(row["cwd"]) == workspace
                       for row in cli("workspace", "list")), "Workspace did not survive restart"
            if phase is None:
                assert cli("terminal", "ls", "--workspace", workspace_id) == []
                assert not worker_file.exists(), "Listing terminals relaunched the worker"
            else:
                assert cli("terminal", "ls", "--workspace", workspace_id) == [terminal]
                assert json.loads(worker_file.read_text())["pid"] == worker_pid, "Terminal worker changed"
                scrollback = printed(phase)
                assert marker + ":0" in scrollback, "Terminal lost its pre-restart output"
            return new, fresh

        with PasswordWire(endpoint["listen"], password, protocol=True) as visitor:
            refused(visitor, RESTART, "access_denied")
            refused(visitor, RESTART, "access_denied", killTerminals=True)
            refused(visitor, SHUTDOWN, "access_denied", keepTerminals=False)
        client_id = str(uuid4())
        with Wire(endpoint["listen"], local, client_id) as owner:
            assert owner.server_info["features"].get(FEATURE) is True
            assert owner.server_info["features"].get("terminalsSurviveRestart") is True
            refused(owner, RESTART, "invalid_request", killTerminals="false")
            refused(owner, RESTART, "invalid_request", reason=17)
            assert read_endpoint() == endpoint, "A refused request changed the daemon"
            # Rust File::try_lock and Python flock use the same native lock.
            waiting_for = endpoint["pid"]
            with os.fdopen(os.open(lifecycle_lock, os.O_RDWR | os.O_NOFOLLOW), "r+b") as held:
                fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
                refused(owner, RESTART, "unsupported")
            verify_unchanged("locked")
            waiting_for = None

            original = config_file.read_bytes()
            wildcard = json.loads(original)
            wildcard.update(listen="0.0.0.0:0", allowRemote=True)
            for phase, changed in (
                ("invalid-config", b'{"listen":'),
                ("nonloopback-config", json.dumps(wildcard).encode()),
            ):
                waiting_for = endpoint["pid"]
                try:
                    replace_config(changed)
                    refused(owner, RESTART, "unsupported")
                finally:
                    replace_config(original)
                verify_unchanged(phase)
                waiting_for = None

            unknown = worker_file.parent / "p-0123456789abcdef"
            with socket.socket(socket.AF_UNIX) as other:
                assert not unknown.exists()
                other.bind(str(unknown))
                other.listen(1)
                try:
                    inode = unknown.stat().st_ino
                    refused(owner, RESTART, "terminal_cleanup_unavailable", killTerminals=True)
                    refused(owner, SHUTDOWN, "terminal_cleanup_unavailable", keepTerminals=False)
                    assert unknown.stat().st_ino == inode, "Drain removed the unknown socket"
                    verify_unchanged("unknown-socket")
                finally:
                    unknown.unlink()

            request_id = str(uuid4())
            reason = "restart fixture keeping the terminal"
            waiting_for = endpoint["pid"]
            owner.send(RESTART, requestId=request_id, killTerminals=False, reason=reason)
            assert owner.receive("status", request_id, timeout=10) == {
                "status": "restart_requested", "clientId": client_id, "requestId": request_id,
                "reason": reason,
            }
        endpoint, local = verify_replacement(endpoint, local, 1)
        waiting_for = None

        if sdk:
            node = shutil.which("node")
            assert node, "Pinned SDK qualification requires Node"
            codec = Path(__file__).with_name("daemon_restart_codec.mjs")

            def sdk_restart(label, mode):
                subprocess.run([node, codec, *sdk, label, endpoint["listen"], mode],
                               env={**env, "DAEMON_RESTART_FIXTURE_TOKEN": local},
                               stdin=subprocess.DEVNULL, check=True, timeout=180)

            for phase, label in enumerate(("0.20.1", "main"), start=2):
                waiting_for = endpoint["pid"]
                sdk_restart(label, "preserve")
                endpoint, local = verify_replacement(endpoint, local, phase)
                waiting_for = None

        def live_processes(terminal):
            terminal = terminal["id"]
            prefix = "fixture-shell-pid-" + uuid4().hex + ":"
            shell(r"""printf '\n%s%s\n' '""" + prefix + """' "$$" """, terminal)
            line = eventually("the fixture shell reports its PID",
                              lambda: next((line for line in cli("terminal", "capture", terminal, "-S")["lines"]
                                            if line.startswith(prefix) and line[len(prefix):].isdigit()), None),
                              bool)
            child = proc_identity(int(line[len(prefix):]))
            worker = proc_identity(json.loads(worker_file.read_text())["pid"])
            assert child is not None and worker is not None and child != worker
            return child, worker

        def verified_cleanup(processes):
            child, worker = processes
            assert not worker_file.exists(), "Success arrived before worker registration was removed"
            assert proc_identity(child[0]) != child, "Success arrived before the shell exited"
            eventually("the original worker exits", lambda: proc_identity(worker[0]),
                       lambda current: current != worker)

        def close_over_wire(kind, processes, **fields):
            client_id, request_id = str(uuid4()), str(uuid4())
            with Wire(endpoint["listen"], local, client_id) as owner:
                owner.send(kind, requestId=request_id, **fields)
                assert owner.receive("status", request_id, timeout=20) == {
                    "status": "restart_requested" if kind == RESTART else "shutdown_requested",
                    "clientId": client_id, "requestId": request_id,
                }
                verified_cleanup(processes)

        def create_terminal():
            return cli("terminal", "create", "--workspace", workspace_id, "--name", "Close fixture")

        processes = live_processes(terminal)
        cli("daemon", "restart", "--kill-terminals", "--listen", endpoint["listen"],
            view=True, error="DAEMON_INVALID_OPTIONS")
        verify_unchanged("cli-conflicting-listen")

        unbound = cli("terminal", "create", "--program", "/bin/sh", "--cwd", str(workspace))["id"]
        def terminal_processes():
            return {row["id"]: (row["pid"], row.get("workspace"))
                    for row in cli("rpc", "terminal.list", "{}")}

        inventory = terminal_processes()
        refuse_pid, bound_workspace = inventory[unbound]
        assert bound_workspace is None
        unbound_identity = proc_identity(refuse_pid)
        assert unbound_identity is not None
        waiting_for = endpoint["pid"]
        cli("daemon", "restart", "--kill-terminals", view=True, error="TERMINAL_CLEANUP_UNAVAILABLE")
        waiting_for = None
        verify_unchanged("cli-unbound-shell")
        assert proc_identity(refuse_pid) == unbound_identity
        assert live_processes(terminal) == processes
        assert terminal_processes() == inventory
        unbound_suffix = uuid4().hex
        # The legacy capture includes ANSI and echo. Only shell output joins these strings.
        cli("terminal", "input", unbound, r"printf '\n%s%s\n' fixture-unbound- " + unbound_suffix,
            "--enter")
        eventually("the refused drain leaves the unbound shell responsive",
                   lambda: cli("terminal", "capture", unbound)["text"],
                   lambda text: "fixture-unbound-" + unbound_suffix in text)
        cli("terminal", "close", unbound)

        original_daemon = proc_identity(endpoint["pid"])
        assert original_daemon is not None
        stopped = cli("daemon", "stop", "--keep-terminals", view=True)
        assert stopped["action"] == "stopped" and stopped["pid"] == endpoint["pid"]
        assert stopped["keepTerminals"] is True and stopped["usedLifecycleRpc"] is True
        assert stopped["forced"] is False
        assert read_endpoint() is None
        eventually("the preserved shutdown daemon exits", lambda: proc_identity(original_daemon[0]),
                   lambda current: current != original_daemon)
        for identity in processes:
            assert proc_identity(identity[0]) == identity, "Keep mode stopped a terminal process"
        assert json.loads(worker_file.read_text())["pid"] == worker_pid

        # A plain start with :0 may choose a new port. Reuse the stopped listener
        # explicitly to test reconnect to the same origin.
        cli("daemon", "start", "--listen", endpoint["listen"])
        kept_listener = endpoint["listen"]
        endpoint, local = verify_replacement(endpoint, local, "cli-stop-start")
        assert endpoint["listen"] == kept_listener
        assert live_processes(terminal) == processes

        second_terminal = create_terminal()
        second_processes = live_processes(second_terminal)
        assert second_processes[0] != processes[0] and second_processes[1] == processes[1]
        original_daemon = proc_identity(endpoint["pid"])
        assert original_daemon is not None
        waiting_for = endpoint["pid"]
        restarted = cli("daemon", "restart", "--kill-terminals", view=True)
        assert restarted["action"] == "restarted" and restarted["acknowledged"] is True
        assert restarted["killTerminals"] is True
        assert restarted["previousWorkerPid"] == original_daemon[0]
        assert restarted["serverId"] == server and restarted["listen"] == endpoint["listen"]
        for tracked_processes in (processes, second_processes):
            verified_cleanup(tracked_processes)
        killed_listener = endpoint["listen"]
        endpoint, local = verify_replacement(endpoint, local)
        assert endpoint["listen"] == killed_listener and restarted["workerPid"] == endpoint["pid"]
        waiting_for = None

        terminal = create_terminal()
        processes = live_processes(terminal)
        waiting_for = endpoint["pid"]
        close_over_wire(RESTART, processes, killTerminals=True)
        endpoint, local = verify_replacement(endpoint, local)
        waiting_for = None

        if sdk:
            for label in ("0.20.1", "main"):
                processes = live_processes(create_terminal())
                waiting_for = endpoint["pid"]
                sdk_restart(label, "close")
                verified_cleanup(processes)
                endpoint, local = verify_replacement(endpoint, local)
                waiting_for = None

        for fields in ({}, {"keepTerminals": False}):
            if read_endpoint() is None:
                cli("daemon", "start")
                endpoint = read_endpoint()
                local = token()
                assert endpoint["serverId"] == server
                assert cli("terminal", "ls", "--workspace", workspace_id) == []
            processes = live_processes(create_terminal())
            daemon = proc_identity(endpoint["pid"])
            assert daemon is not None
            close_over_wire(SHUTDOWN, processes, **fields)
            eventually("graphical shutdown removes the endpoint", endpoint_file.exists, lambda exists: not exists)
            eventually("the shut down daemon exits", lambda: proc_identity(daemon[0]), lambda current: current != daemon)
    finally:
        try:
            # If an assertion catches the handoff gap, wait for the detached replacement
            # before stopping the fixture. Never signal a PID taken from its endpoint.
            if waiting_for is not None:
                deadline = time.monotonic() + 20
                while time.monotonic() < deadline:
                    current = read_endpoint()
                    if current is not None and current["pid"] != waiting_for:
                        break
                    time.sleep(0.1)
            if endpoint_file.exists():
                cli("daemon", "stop", "--timeout", "55")
        finally:
            if worker_file.exists():
                stop_owned_worker(worker_file)
                eventually("fixture worker removes its record", worker_file.exists, lambda exists: not exists)

    print("PASS: graphical and CLI lifecycle refusal, terminal preservation, explicit teardown, and verified replacement")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-daemon-restart-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
