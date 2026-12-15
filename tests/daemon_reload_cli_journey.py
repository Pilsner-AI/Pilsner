#!/usr/bin/env python3
"""Check the legacy, detailed Pilsner, and pinned reload wires on loopback."""
import base64
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import shlex
import socket
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost


REPORT = {"appliedPaths": ["providers"], "restartRequiredPaths": ["listen"],
          "overrideControlledPaths": ["relayUrl"]}
PINNED = {"appliedPaths": ["providers"], "restartRequiredPaths": ["daemon.listen"],
          "overrideControlledPaths": ["app.baseUrl"]}
FEATURES = {"daemonConfigReload": True, "pilsnerReloadReport": True}
SECRET = "synthetic-private-host-data"
REQUEST = "daemon.config.reload.request"
RESPONSE = "daemon.config.reload.response"


def peer(listener, features, wire, *, failure=None):
    def read_exact(stream, size):
        data = stream.read(size)
        assert len(data) == size
        return data

    with listener.accept()[0] as conn, conn.makefile("rb") as source:
        conn.settimeout(20)
        assert source.readline().startswith(b"GET /ws ")
        headers = {}
        while (line := source.readline()) != b"\r\n":
            name, value = line.split(b":", 1)
            headers[name.lower()] = value.strip()
        key = headers[b"sec-websocket-key"] + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        digest = base64.b64encode(hashlib.sha1(key).digest())
        conn.sendall(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
                     b"Connection: Upgrade\r\nSec-WebSocket-Accept: " + digest + b"\r\n\r\n")

        def recv():
            first = source.read(1)
            if not first or first == b"\x88":
                return None
            assert first == b"\x81"
            size = read_exact(source, 1)[0]
            assert size & 128
            size &= 127
            if size == 126:
                size = int.from_bytes(read_exact(source, 2), "big")
            assert size < 4096
            mask = read_exact(source, 4)
            return json.loads(bytes(char ^ mask[i % 4] for i, char in enumerate(read_exact(source, size))))

        def send(kind, **payload):
            data = json.dumps({"type": "session", "message": {"type": kind, "payload": payload}}).encode()
            lead = bytes([0x81, len(data)]) if len(data) < 126 else b"\x81\x7e" + len(data).to_bytes(2, "big")
            conn.sendall(lead + data)

        hello = recv()
        assert hello["type"] == "hello" and hello["protocolVersion"] == 1
        assert hello["auth"] in ({"kind": "password", "password": SECRET},
                                 {"kind": "localCredential", "token": SECRET})
        send("status", status="server_info", protocolVersion=1, serverId=SECRET, features=features)
        incoming = recv()
        if wire is None:
            assert incoming is None
            return
        assert incoming["type"] == "session"
        message = incoming["message"]
        request_id = message["requestId"]
        if wire == "pinned":
            assert message == {"type": REQUEST, "requestId": request_id}
            # The first reply belongs to a different request.
            send(RESPONSE, requestId="unrelated", appliedPaths=[SECRET])
            if failure == "reject":
                send("rpc_error", requestType=REQUEST, requestId=request_id, error=SECRET)
            else:
                report = PINNED if failure is None else {**PINNED, "appliedPaths": [f"/tmp/{SECRET}"]}
                send(RESPONSE, requestId=request_id, **report, configPath=f"/tmp/{SECRET}")
        else:
            assert message["type"] == "pilsner.request" and message["action"] == "reload"
            assert message["args"] == ({} if wire == "raw" else {"details": True})
            if wire == "raw":
                assert message["idempotencyKey"] == "legacy-reload-fixture"
            if failure == "reject":
                send("pilsner.error", requestId=request_id, message=SECRET)
            else:
                report = {} if wire == "raw" else REPORT
                if failure == "missing":
                    report = {"appliedPaths": ["providers"]}
                send("pilsner.response", requestId=request_id,
                     result={"reloaded": True, **report, "private": SECRET})
        assert recv() is None


def exercise(binary, root):
    home = root / "a 'quoted' home"
    runtime = home / "runtime"
    runtime.mkdir(parents=True, mode=0o700)
    (runtime / "local-credential").write_text(SECRET)
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root),
           "LANG": "C.UTF-8", "TOKIO_WORKER_THREADS": "2", "PILSNER_PASSWORD": SECRET}

    def invoke(target, *flags, extra=None, fail=None):
        result = subprocess.run([binary, "--home", home, *target, "daemon", "reload", *flags],
                                env={**env, **(extra or {})}, capture_output=True, text=True, timeout=65)
        assert SECRET not in result.stdout + result.stderr, result
        if fail:
            assert result.returncode == 1 and not result.stdout, result
            assert json.loads(result.stderr)["error"]["code"] == fail, result
        else:
            assert result.returncode == 0 and not result.stderr, result
        return result.stdout

    def call(*flags, features=FEATURES, wire="details", remote=False, failure=None, fail=None):
        with socket.create_server(("127.0.0.1", 0)) as listener, ThreadPoolExecutor(max_workers=1) as pool:
            listener.settimeout(20)
            endpoint = f"127.0.0.1:{listener.getsockname()[1]}"
            if remote:
                target = ("--host", f"ws://{endpoint}/ws")
            else:
                target = ()
                (runtime / "endpoint.json").write_text(json.dumps({
                    "listen": endpoint, "pid": os.getpid(), "serverId": SECRET,
                }))
            pending = pool.submit(peer, listener, features, wire, failure=failure)
            output = invoke(target, *flags, fail=fail)
            pending.result(timeout=25)
            if remote:
                assert str(home) not in output and endpoint not in output
            return output

    report = json.loads(call("--format", "json"))
    command = report.pop("restartCommand")
    assert report == REPORT
    assert shlex.split(command) == ["pilsner", "daemon", "restart", "--home", str(home)]
    assert call() == (
        "Configuration reloaded.\n\nWarning: These changes require a daemon restart:\n"
        f"  listen\n\nRun: {command}\n"
        "\nWarning: These settings are controlled by daemon launch overrides:\n  relayUrl\n"
    )
    assert call("--quiet") == "daemon-config\n"
    assert call("--json", "--quiet") == "daemon-config\n"
    assert call("--json", "--key", "legacy-reload-fixture", features={}, wire="raw") == '{"reloaded":true}\n'
    assert json.loads(call("--format", "json", remote=True)) == {**REPORT, "restartCommand": None}
    assert call("--format", "yaml").startswith("---\n")
    print("PASS: detailed Pilsner reload, local restart guidance, quiet, and legacy bare JSON")

    pinned = {"daemonConfigReload": True}
    assert json.loads(call("--format", "json", features=pinned, wire="pinned", remote=True)) == {
        **PINNED, "restartCommand": None,
    }
    human = call(features=pinned, wire="pinned", remote=True)
    assert "  daemon.listen\n" in human and "Restart this daemon on its host." in human and "Run:" not in human
    call("--format", "json", features={}, wire=None, fail="DAEMON_RELOAD_UNSUPPORTED")
    call("--format", "json", features=pinned, wire="pinned", remote=True,
         failure="reject", fail="DAEMON_RELOAD_FAILED")
    call("--format", "json", features=pinned, wire="pinned", remote=True,
         failure="private", fail="DAEMON_RELOAD_INVALID_REPORT")
    call("--format", "json", failure="missing", fail="DAEMON_RELOAD_INVALID_REPORT")
    call("--format", "json", failure="reject", fail="DAEMON_RELOAD_FAILED")
    print("PASS: pinned correlation, remote restart guidance, and private or invalid response rejection")

    with socket.create_server(("127.0.0.1", 0)) as listener:
        endpoint = f"ws://127.0.0.1:{listener.getsockname()[1]}/ws"
        for name in ("PILSNER_AGENT_ID", "PILSNER_WORKSPACE_ID"):
            for flags in (("--format", "json"), ("--json",)):
                invoke(("--host", endpoint), *flags, extra={name: SECRET}, fail="DAEMON_RELOAD_SCOPE")
        listener.setblocking(False)
        try:
            conn, _ = listener.accept()
        except BlockingIOError:
            pass
        else:
            conn.close()
            raise AssertionError("scoped reload opened a daemon connection")
    print("PASS: scoped launches are rejected before connecting")


def live(binary, root, override):
    home = root / ("overridden" if override else "normal")
    home.mkdir(mode=0o700)
    env = {"HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "TOKIO_WORKER_THREADS": "2"}
    config = home / "config.json"
    initial = {"listen": "127.0.0.1:0", "providers": {"codex": {"disabled": True}}}
    config.write_text(json.dumps(initial))
    launch = ("--listen", "127.0.0.1:0") if override else ()

    def invoke(*args, fail=False):
        result = subprocess.run([binary, "--home", home, *args], env=env, text=True,
                                capture_output=True, timeout=65)
        assert SECRET not in result.stdout + result.stderr
        assert result.returncode == int(fail), (result.returncode, result.stderr)
        return json.loads(result.stderr if fail else result.stdout)

    def report(fail=False):
        return invoke("daemon", "reload", "--format", "json", fail=fail)

    with FixtureHost(binary, home, env, run_args=launch) as daemon:
        endpoint = daemon.start()
        assert report()["appliedPaths"] == []
        changed = {**initial, "listen": "127.0.0.1:7", "trustedWorkspaces": ["local-fixture"],
                   "providers": {"codex": {"disabled": False, "probe": False, "env": {"VALUE": SECRET}}}}
        config.write_text(json.dumps(changed))
        updated = report()
        assert updated["appliedPaths"] == ["providers", "trustedWorkspaces"], updated
        assert updated["restartRequiredPaths"] == ([] if override else ["listen"])
        assert updated["overrideControlledPaths"] == (["listen"] if override else [])
        assert json.loads(daemon.endpoint.read_text()) == endpoint
        steady = {**updated, "appliedPaths": [], "overrideControlledPaths": []}
        assert report() == steady
        config.write_text(json.dumps({**changed, "unknown": SECRET}))
        assert report(fail=True)["error"]["code"] == "DAEMON_RELOAD_FAILED"
        broken = {**initial, "providers": {SECRET: {"agentModeTransitions": {"bad": ["missing"]}}}}
        config.write_text(json.dumps(broken))
        error = report(fail=True)["error"]
        assert error["code"] == "DAEMON_RELOAD_FAILED" and "agentModeTransitions" in error["message"]
        config.write_text(json.dumps(changed))
        assert report() == steady
        config.write_text(json.dumps(initial))
        restored = report()
        assert restored["appliedPaths"] == ["providers", "trustedWorkspaces"]
        assert restored["restartRequiredPaths"] == []
        assert restored["overrideControlledPaths"] == (["listen"] if override else [])
        assert report()["overrideControlledPaths"] == []
        assert invoke("--json", "daemon", "reload") == {"reloaded": True}
        assert json.loads(daemon.endpoint.read_text()) == endpoint
    print("PASS: authenticated reload with stable listener, invalid edit recovery and override =", override)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-daemon-reload-") as directory:
        binary = Path(sys.argv[1]).resolve(strict=True)
        exercise(binary, Path(directory))
        for override in (False, True):
            live(binary, Path(directory), override)
