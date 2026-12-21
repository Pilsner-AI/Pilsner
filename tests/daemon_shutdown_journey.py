#!/usr/bin/env python3
"""Verify owner-only graphical shutdown against disposable foreground daemons."""

import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from uuid import uuid4

from daemon_password_journey import PasswordWire, ping
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


SHUTDOWN = "shutdown_server_request"
RESTART = "restart_server_request"


@contextmanager
def foreground(binary, home, env):
    host = FixtureHost(binary, home, env)
    try:
        endpoint = host.start()
        token = (home / "runtime/local-credential").read_text().strip()
        assert token, "Fixture did not publish its local credential"
        yield host, endpoint, token
    finally:
        # Stop only the child we started, including when setup or an assertion fails.
        child = host.child
        if child is not None and child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=15)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=10)


def refused(wire, kind, code, **fields):
    request_id = str(uuid4())
    wire.send(kind, requestId=request_id, **fields)
    reply = wire.receive("rpc_error", request_id, timeout=10)
    assert (reply["requestType"], reply["code"]) == (kind, code), reply
    ping(wire)


def stopped(host):
    assert host.child.wait(timeout=60) == 0, "Fixture failed to exit cleanly after its acknowledgement"
    assert not host.endpoint.exists(), "Stopped daemon left its endpoint behind"


def exercise(binary, root, sdk):
    home, workspace = root / "home", root / "workspace"
    home.mkdir()
    workspace.mkdir()
    password = "fixture-shutdown-" + uuid4().hex
    password_file = home / "password"
    password_file.write_text(password + "\n")
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "passwordFile": str(password_file),
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }))
    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2"}

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args],
                                cwd=workspace, env=env, stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=40, check=True)
        return json.loads(result.stdout)

    with foreground(binary, home, env) as (host, initial, initial_token):
        workspace_id = cli("workspace", "create", workspace)["id"]
        listen = initial["listen"]
        with PasswordWire(listen, password, protocol=True) as visitor:
            refused(visitor, SHUTDOWN, "access_denied", keepTerminals=True)
        client_id = str(uuid4())
        with Wire(listen, initial_token, client_id) as owner:
            assert owner.server_info["features"]["pilsnerShutdownKeepTerminals"] is True
            refused(owner, SHUTDOWN, "invalid_request", keepTerminals="true")
            refused(owner, SHUTDOWN, "unsupported")
            refused(owner, SHUTDOWN, "unsupported", keepTerminals=False)
            refused(owner, RESTART, "unsupported")
            assert host.child.poll() is None and host.endpoint.exists(), "Refusal stopped the daemon"
            request_id = str(uuid4())
            owner.send(SHUTDOWN, requestId=request_id, keepTerminals=True)
            assert owner.receive("status", request_id, timeout=10) == {
                "status": "shutdown_requested", "clientId": client_id, "requestId": request_id,
            }
            stopped(host)

    previous, previous_token = initial, initial_token

    def verify_restart(endpoint, token):
        assert endpoint["serverId"] == initial["serverId"], "Server identity changed on restart"
        assert endpoint["pid"] != previous["pid"], "Fixture did not start another process"
        assert token != previous_token, "Local credential was not rotated on restart"
        assert any(row["id"] == workspace_id and Path(row["cwd"]) == workspace
                   for row in cli("workspace", "list")), "Workspace did not persist across shutdown"

    if sdk:
        node = shutil.which("node")
        assert node, "Pinned SDK qualification requires Node"
        codec = Path(__file__).with_name("daemon_shutdown_codec.mjs")
        for label in ("0.20.1", "main"):
            with foreground(binary, home, env) as (host, endpoint, token):
                verify_restart(endpoint, token)
                subprocess.run([node, codec, *sdk, label, endpoint["listen"]],
                               env={**env, "DAEMON_SHUTDOWN_FIXTURE_TOKEN": token},
                               stdin=subprocess.DEVNULL, check=True, timeout=180)
                stopped(host)
                previous, previous_token = endpoint, token

    with foreground(binary, home, env) as (_, endpoint, token):
        verify_restart(endpoint, token)
        with Wire(endpoint["listen"], token, str(uuid4())) as owner:
            ping(owner)
    print("PASS: graphical shutdown refusal, acknowledgement, clean exit, and persisted restart")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-daemon-shutdown-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
