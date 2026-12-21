#!/usr/bin/env python3
"""Verify owner-only graphical restart and live terminal survival on an isolated host."""

import argparse
import fcntl
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
from uuid import uuid4

from daemon_password_journey import PasswordWire, ping
from daemon_shutdown_journey import foreground, refused
from mcp_voice_journey import Wire
from service_journey import eventually, stop_owned_worker


RESTART = "restart_server_request"
FEATURE = "pilsnerRestartKeepTerminals"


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

    def cli(*args):
        call = subprocess.run([binary, "--home", home, "--json", *args],
                              cwd=workspace, env=env, stdin=subprocess.DEVNULL,
                              capture_output=True, timeout=70)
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
            refused(owner, RESTART, "unsupported")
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

        def shell(text):
            cli("terminal", "send-keys", terminal_id, "-l", text, "--workspace", workspace_id)
            cli("terminal", "send-keys", terminal_id, "Enter", "--workspace", workspace_id)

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

        def verify_replacement(old, old_token, phase):
            new = eventually("new daemon publishes its endpoint", read_endpoint,
                             lambda row: row is not None and row["pid"] != old["pid"], timeout=60)
            fresh = token()
            assert new["serverId"] == server, "Server identity changed across restart"
            assert fresh and fresh != old_token, "Local credential did not rotate"
            assert cli("daemon", "status")["pid"] == new["pid"]
            with Wire(new["listen"], fresh, str(uuid4())) as owner:
                assert owner.server_info["features"].get(FEATURE) is True
                ping(owner)
            assert any(row["id"] == workspace_id and Path(row["cwd"]) == workspace
                       for row in cli("workspace", "list")), "Workspace did not survive restart"
            assert cli("terminal", "ls", "--workspace", workspace_id) == [terminal]
            assert json.loads(worker_file.read_text())["pid"] == worker_pid, "Terminal worker changed"
            scrollback = printed(phase)
            assert marker + ":0" in scrollback, "Terminal lost its pre-restart output"
            return new, fresh

        with PasswordWire(endpoint["listen"], password, protocol=True) as visitor:
            refused(visitor, RESTART, "access_denied")
        client_id = str(uuid4())
        with Wire(endpoint["listen"], local, client_id) as owner:
            assert owner.server_info["features"].get(FEATURE) is True
            refused(owner, RESTART, "invalid_request", killTerminals="false")
            refused(owner, RESTART, "invalid_request", reason=17)
            refused(owner, RESTART, "unsupported", killTerminals=True)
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
            for phase, label in enumerate(("0.20.1", "main"), start=2):
                waiting_for = endpoint["pid"]
                subprocess.run([node, codec, *sdk, label, endpoint["listen"]],
                               env={**env, "DAEMON_RESTART_FIXTURE_TOKEN": local},
                               stdin=subprocess.DEVNULL, check=True, timeout=180)
                endpoint, local = verify_replacement(endpoint, local, phase)
                waiting_for = None
        cli("terminal", "kill", terminal_id, "--workspace", workspace_id)
        assert cli("terminal", "ls", "--workspace", workspace_id) == []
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

    print("PASS: graphical restart refusal, acknowledgement, endpoint and credential replacement, and live terminal survival")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-daemon-restart-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
