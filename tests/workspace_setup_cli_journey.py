#!/usr/bin/env python3
"""Verify pinned setup negotiation and interrupted setup on a disposable checkout."""
import base64
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from uuid import UUID, uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


ID = "workspace-fixture"
PRIVATE = "synthetic-private-workspace-error"
REQUEST = "workspace.setup.run.request"
RESPONSE = "workspace.setup.run.response"
STATUS_REQUEST = "workspace_setup_status_request"
STATUS_RESPONSE = "workspace_setup_status_response"


class SetupWire(Wire):
    capture_inbound = {STATUS_REQUEST}
    capture_outbound = {STATUS_RESPONSE}


def peer(listener, scenario):
    def exact(source, count):
        data = source.read(count)
        assert len(data) == count
        return data

    with listener.accept()[0] as conn, conn.makefile("rb") as source:
        conn.settimeout(15)
        assert source.readline().startswith(b"GET /ws ")
        headers = {}
        while (line := source.readline()) != b"\r\n":
            name, value = line.split(b":", 1)
            headers[name.lower()] = value.strip()
        key = headers[b"sec-websocket-key"] + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        accept = base64.b64encode(hashlib.sha1(key).digest())
        conn.sendall(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
                     b"Connection: Upgrade\r\nSec-WebSocket-Accept: " + accept + b"\r\n\r\n")

        def recv():
            first = source.read(1)
            if not first or first == b"\x88":
                return None
            assert first == b"\x81"
            size = exact(source, 1)[0]
            assert size & 128
            size &= 127
            if size == 126:
                size = int.from_bytes(exact(source, 2), "big")
            assert size < 4096
            mask = exact(source, 4)
            return json.loads(bytes(char ^ mask[i % 4] for i, char in enumerate(exact(source, size))))

        def send(kind, **payload):
            data = json.dumps({"type": "session", "message": {"type": kind, "payload": payload}}).encode()
            head = bytes([0x81, len(data)]) if len(data) < 126 else b"\x81\x7e" + len(data).to_bytes(2, "big")
            conn.sendall(head + data)

        hello = recv()
        assert hello["type"] == "hello" and hello["protocolVersion"] == 1
        assert hello["auth"]["password"] == PRIVATE
        features = {} if scenario == "legacy" else {
            "workspaceSetupRun": "true" if scenario == "bad-capability" else True,
        }
        send("status", status="server_info", protocolVersion=1, serverId=PRIVATE, features=features)
        wire = recv()
        if scenario in ("legacy", "bad-capability"):
            assert wire is None
            return
        request = wire["message"]
        request_id = request["requestId"]
        assert UUID(request_id).version == 4
        assert wire == {"type": "session", "message": {
            "type": REQUEST, "requestId": request_id, "workspaceId": ID,
        }}
        if scenario == "disconnect":
            return
        send(RESPONSE, requestId="unrelated", workspaceId=ID, started=True, error=None)
        send("rpc_error", requestId=request_id, requestType="unrelated", error=PRIVATE)
        if scenario == "rpc-error":
            send("rpc_error", requestId=request_id, requestType=REQUEST, error=PRIVATE)
        elif scenario == "missing-error":
            send(RESPONSE, requestId=request_id, workspaceId=ID, started=True)
        else:
            send(RESPONSE, requestId=request_id,
                 workspaceId=PRIVATE if scenario == "wrong-workspace" else ID,
                 started=scenario in ("started", "wrong-workspace"),
                 error=PRIVATE if scenario == "rejected" else None, cwd=PRIVATE)
        assert recv() is None, "CLI sent more than one setup request"


def exercise(binary, root):
    home = root / "unused-home"
    marker = root / "ssh-started"
    ssh = root / "unexpected-ssh"
    ssh.write_text('#!/bin/sh\n: > "$SETUP_TEST_SSH_MARKER"\nexit 23\n')
    ssh.chmod(0o700)
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root),
           "TOKIO_WORKER_THREADS": "2", "PILSNER_PASSWORD": PRIVATE,
           "PILSNER_SSH_EXECUTABLE": str(ssh), "SETUP_TEST_SSH_MARKER": str(marker)}

    def invoke(host, *flags, id=ID, fail=None, extra=None):
        reply = subprocess.run(
            [binary, "--home", home, "--host", host, "workspace", "setup", id, *flags],
            env={**env, **(extra or {})}, capture_output=True, text=True, timeout=65,
        )
        assert PRIVATE not in reply.stdout + reply.stderr, reply
        if fail is None:
            assert reply.returncode == 0 and not reply.stderr, reply
        else:
            assert reply.returncode == 1 and not reply.stdout, reply
            assert json.loads(reply.stderr)["error"]["code"] == fail, reply
        return reply.stdout

    def no_connection(listener):
        listener.setblocking(False)
        try:
            conn, _ = listener.accept()
        except BlockingIOError:
            pass
        else:
            conn.close()
            raise AssertionError("Unexpected or repeated connection")

    def endpoint(listener):
        return f"ws://127.0.0.1:{listener.getsockname()[1]}/ws"

    def call(scenario, *flags, fail=None):
        with socket.create_server(("127.0.0.1", 0)) as listener, ThreadPoolExecutor(max_workers=1) as pool:
            listener.settimeout(20)
            pending = pool.submit(peer, listener, scenario)
            result = invoke(endpoint(listener), *flags, fail=fail)
            pending.result(timeout=25)
            no_connection(listener)
            return result

    assert json.loads(call("started", "--format", "json")) == {"workspaceId": ID, "status": "started"}
    assert json.loads(call("already", "--json")) == {"workspaceId": ID, "status": "already_allowed"}
    assert call("started", "--quiet") == f"{ID}\n"
    assert call("started").split() == ["WORKSPACE", "ID", "STATUS", ID, "started"]
    assert call("already", "--format", "yaml").startswith("---\n")
    for scenario in ("legacy", "bad-capability"):
        call(scenario, "--json", fail="DAEMON_UPDATE_REQUIRED")
    for scenario in ("rejected", "rpc-error", "wrong-workspace", "missing-error", "disconnect"):
        call(scenario, "--json", fail="WORKSPACE_SETUP_FAILED")
    print("PASS: exact request, reply correlation, capability gate, output, and redacted failures without retry")

    with socket.create_server(("127.0.0.1", 0)) as listener:
        for env_key in ("PILSNER_AGENT_ID", "PILSNER_WORKSPACE_ID"):
            invoke(endpoint(listener), "--json", extra={env_key: PRIVATE}, fail="WORKSPACE_SETUP_SCOPE")
        invoke(endpoint(listener), "--json", id=" ", fail="INVALID_WORKSPACE_ID")
        invoke(endpoint(listener), "--json", "--key", PRIVATE, fail="INVALID_OPTIONS")
        no_connection(listener)
    invoke("ssh://fixture.invalid", "--json", fail="WORKSPACE_SETUP_UNSUPPORTED_TRANSPORT")
    assert not marker.exists() and not home.exists()
    print("PASS: scoped, malformed, and SSH invocations fail before connecting")


def recovery(binary, root, capture=None):
    home, repo = root / "isolated", root / "project"
    home.mkdir(mode=0o700)
    repo.mkdir()
    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root),
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
    config = home / "config.json"
    config_base = {"listen": "127.0.0.1:0", "providers": {
        name: {"disabled": True, "probe": False} for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")
    }}
    config.write_text(json.dumps(config_base))

    def cli(*args, fail=False):
        result = subprocess.run([binary, "--home", home, *args], text=True, env=env, cwd=repo,
                                capture_output=True, timeout=90)
        assert result.returncode == int(fail), (args, result.stderr)
        return json.loads(result.stderr if fail else result.stdout)

    def git(*args):
        subprocess.run(["git", *args], cwd=repo, env=env, check=True, timeout=30)

    git("init", "-q", "-b", "main")
    script = "echo started >> runs; while [ ! -f release ]; do sleep 0.05; done; touch finished"
    (repo / "pilsner.json").write_text(json.dumps({"worktree": {"setup": script}}))
    git("add", "pilsner.json")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "seed")
    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        source = cli("--json", "workspace", "create", str(repo))["id"]
        row = cli("workspace", "create", "--path", str(repo), "--isolation", "worktree",
                  "--new-branch", "setup-interruption", "--base", "main", "--format", "json")
        wid, tree = row["workspaceId"], Path(row["cwd"])
        def assert_setup(expected_status):
            token = (home / "runtime/local-credential").read_text().strip()
            request = uuid4().hex
            with SetupWire(endpoint["listen"], token, uuid4().hex, capture) as wire:
                wire.send(STATUS_REQUEST, workspaceId=wid, requestId=request)
                reply = wire.receive(STATUS_RESPONSE, request)
            detail = reply["snapshot"]["detail"]
            assert reply["snapshot"]["status"] == expected_status, reply
            assert detail["type"] == "worktree_setup", detail
            assert detail["worktreePath"] == str(tree), detail
            assert detail["branchName"] == "setup-interruption", detail

        assert_setup("blocked")
        config.write_text(json.dumps({**config_base, "trustedWorkspaces": [source, wid]}))
        cli("--json", "daemon", "reload")
        setup = ("workspace", "setup", wid, "--json")
        assert cli(*setup)["status"] == "started"
        end = time.monotonic() + 20
        while not (tree / "runs").exists():
            assert time.monotonic() < end, "setup did not begin"
            time.sleep(0.02)
        assert cli(*setup)["status"] == "already_allowed"
        assert_setup("running")
        endpoint = host.restart()
        assert_setup("failed")
        (tree / "release").touch()
        assert cli(*setup, fail=True)["error"]["code"] == "WORKSPACE_SETUP_FAILED"
        with sqlite3.connect((home / "data/pilsner.db").as_uri() + "?mode=ro", uri=True) as db:
            result = db.execute("SELECT json_extract(metadata,'$.setupStatus') FROM workspaces WHERE id=?",
                                (wid,)).fetchone()
            assert result == ("failed",), result
        assert (tree / "runs").read_text() == "started\n"
        assert not (tree / "finished").exists()
    print("PASS: interrupted setup recovered without rerunning an accepted command")


if __name__ == "__main__":
    if len(sys.argv) not in (2, 3):
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner [CAPTURE_JSON]")
    with tempfile.TemporaryDirectory(prefix="pilsner-workspace-setup-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
        captured = []
        recovery(Path(sys.argv[1]).resolve(strict=True), Path(directory), captured)
        if len(sys.argv) == 3:
            with Path(sys.argv[2]).open("x") as output:
                json.dump(captured, output)
