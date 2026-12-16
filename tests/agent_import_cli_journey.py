#!/usr/bin/env python3
"""Exercise both agent import commands against a synthetic local owner endpoint."""
import base64
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
from uuid import UUID


SESSION = "synthetic-codex-thread_12"
AGENT = "agt_fixture"
SERVER = "synthetic-import-host"
PRIVATE = "fixture-only-secret"


def peer(listener, expected, scenario):
    with listener.accept()[0] as conn, conn.makefile("rb") as source:
        conn.settimeout(10)
        assert source.readline().startswith(b"GET /ws ")
        headers = {}
        while (line := source.readline()) != b"\r\n":
            name, value = line.split(b":", 1)
            headers[name.lower()] = value.strip()
        key = headers[b"sec-websocket-key"] + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        accept = base64.b64encode(hashlib.sha1(key).digest())
        conn.sendall(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
                     b"Connection: Upgrade\r\nSec-WebSocket-Accept: " + accept + b"\r\n\r\n")

        def exact(size):
            data = source.read(size)
            assert len(data) == size
            return data

        def recv():
            first = source.read(1)
            if first in (b"", b"\x88"):
                return None
            assert first == b"\x81"
            size = exact(1)[0]
            assert size & 128
            size &= 127
            if size == 126:
                size = int.from_bytes(exact(2), "big")
            assert size < 4096
            mask = exact(4)
            return json.loads(bytes(char ^ mask[i % 4] for i, char in enumerate(exact(size))))

        def send(kind, **payload):
            data = json.dumps({"type": "session", "message": {"type": kind, "payload": payload}}).encode()
            lead = bytes([0x81, len(data)]) if len(data) < 126 else b"\x81\x7e" + len(data).to_bytes(2, "big")
            conn.sendall(lead + data)

        hello = recv()
        assert hello["type"] == "hello" and hello["protocolVersion"] == 1
        assert hello["auth"] == {"kind": "localCredential", "token": PRIVATE}
        send("status", status="server_info", protocolVersion=1, serverId=SERVER)
        frame = recv()
        msg = frame["message"]
        ident = msg["requestId"]
        key = msg["idempotencyKey"]
        assert frame == {"type": "session", "message": {
            "type": "pilsner.request", "action": "agent.import", "args": expected,
            "requestId": ident, "idempotencyKey": key,
        }}
        assert UUID(ident).version == 4
        if expected["labels"]:
            assert key == "import-retry"
        else:
            assert UUID(key).version == 4

        if scenario == "rejected":
            send("pilsner.error", requestId=ident, message=PRIVATE)
        else:
            send("pilsner.response", requestId="unrelated", result={"id": "never-use-this"})
            send("pilsner.response", requestId=ident, result={
                "id": AGENT, "provider": "codex", "workspaceId": "ws_fixture",
                "sessionId": "another-thread" if scenario == "mismatched" else SESSION,
                "title": "Existing session", "status": "running" if scenario == "running" else "idle",
            })
        assert recv() is None, "Import sent another request"


def exercise(binary, root):
    home = root / "home"
    runtime = home / "runtime"
    runtime.mkdir(parents=True, mode=0o700)
    endpoint = runtime / "endpoint.json"
    (runtime / "local-credential").write_text(PRIVATE)
    working = root / "working"
    working.mkdir()
    (working / "nested").mkdir()
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root),
           "LANG": "C.UTF-8", "TOKIO_WORKER_THREADS": "2"}
    agent = ("agent", "import", SESSION, "--provider", "codex")
    alias = ("import", SESSION, "--provider", "codex")

    def cli(*args, extra=None, success=True):
        result = subprocess.run([binary, "--home", home, *args], cwd=working,
                                env={**env, **(extra or {})}, input=PRIVATE, capture_output=True,
                                text=True, timeout=15)
        assert PRIVATE not in result.stdout + result.stderr
        assert (result.returncode == 0) == success, (args, result)
        if success:
            assert not result.stderr, result
        else:
            assert not result.stdout and result.stderr, result
        return result

    def make_endpoint(listener):
        port = listener.getsockname()[1]
        endpoint.write_text(json.dumps({
            "listen": f"127.0.0.1:{port}", "pid": os.getpid(), "serverId": SERVER,
        }))
        return f"ws://127.0.0.1:{port}/ws"

    def call(*args, labels=None, path=working, scenario=None, error=None):
        expected = {"provider": "codex", "sessionId": SESSION, "cwd": str(path), "labels": labels or {}}
        with socket.create_server(("127.0.0.1", 0)) as listener, ThreadPoolExecutor(1) as pool:
            listener.settimeout(12)
            make_endpoint(listener)
            future = pool.submit(peer, listener, expected, scenario)
            result = cli(*args, success=error is None)
            future.result(timeout=15)
            if error:
                assert json.loads(result.stderr)["error"]["code"] == error, result
                return
            return result.stdout

    receipt = json.loads(call("--json", *agent))
    assert receipt == {"agentId": AGENT, "status": "created", "provider": "codex",
                       "cwd": str(working), "title": "Existing session"}, receipt
    options = ("--key", "import-retry", *alias, "--cwd", "nested",
               "--label", "team=old", "--label", "team=ops", "--label", "data=a=b,c")
    expected = {"team": "ops", "data": "a=b,c"}
    for _ in range(2):
        receipt = json.loads(call("--format", "json", *options, labels=expected, path=working / "nested",
                                  scenario="running"))
        assert receipt["cwd"] == str(working / "nested") and receipt["status"] == "running"
    assert call("--quiet", *agent).strip() == AGENT
    table = call(*alias)
    assert "AGENT ID" in table and "STATUS" in table and "Existing session" in table, table
    call("--json", *agent, scenario="rejected", error="AGENT_IMPORT_FAILED")
    call("--json", *agent, scenario="mismatched", error="AGENT_IMPORT_INVALID_RECEIPT")

    with socket.create_server(("127.0.0.1", 0)) as listener:
        remote = make_endpoint(listener)
        for command, extra in [
            (("agent", "import", SESSION), None),
            (("import", SESSION), None),
            (("agent", "import", SESSION, "--provider", "claude"), None),
            (("import", SESSION, "--provider", "codex", "--dry-run"), None),
            (("import", "paseo", "--provider", "codex"), None),
            (("import", "paseo", "--dry-run", "--report"), None),
            (("agent", "import", "--provider", "codex", "--", "-"), None),
            (("agent", "import", "x" * 257, "--provider", "codex"), None),
            (("agent", "import", "bad\nid", "--provider", "codex"), None),
            ((*agent, "--cwd", " "), None),
            ((*agent, "--workspace-id", "ws_stub", "--new-workspace"), None),
            (("import", "paseo", "--new-workspace"), None),
            ((*agent, "--label", "bad"), None),
            ((*agent, "--label", "Paseo.parent-agent-id=spoofed"), None),
            (("--host", remote, *agent), None),
            (alias, {"PILSNER_HOST": remote}),
            (alias, {"PILSNER_WORKSPACE_ID": "ws_fixture"}),
            (agent, {"PILSNER_AGENT_ID": "agt_caller"}),
            (agent, {"PILSNER_AGENT_SERVER_ID": SERVER}),
            (("rpc", "agent.import", "-"), None),
            (("rpc", "agent.import", "{}"), {"PILSNER_WORKSPACE_ID": "ws_fixture"}),
            (("--host", remote, "rpc", "agent.import", "{}"), None),
            (("agent", "sessions", "--limit", "201"), None),
            (("agent", "sessions", "--all", "--cwd", "."), None),
            (("agent", "sessions", "--all", "--workspace-id", "ws_fixture"), None),
            (("agent", "sessions", "--since", "invalid"), None),
            (("agent", "sessions"), {"PILSNER_AGENT_ID": "agt_caller"}),
            (("--host", remote, "agent", "sessions"), None),
            (("rpc", "agent.sessions", "{}"), {"PILSNER_WORKSPACE_ID": "ws_fixture"}),
            (("--host", remote, "rpc", "agent.sessions", "{}"), None),
        ]:
            cli(*command, extra=extra, success=False)
        listener.setblocking(False)
        try:
            conn, _ = listener.accept()
        except BlockingIOError:
            pass
        else:
            conn.close()
            raise AssertionError("Rejected import reached the endpoint")

    # Existing import syntax remains visible and reaches snapshot handling locally.
    help_text = cli("import", "--help").stdout
    assert all(flag in help_text for flag in ("--report", "--configuration", "--rollback", "--source"))
    assert "paseo" in help_text and "--provider" in help_text
    snapshot = root / "snapshot"
    snapshot.mkdir()
    (snapshot / "server-id").write_text("synthetic-snapshot-host\n")
    report = json.loads(cli("--json", "import", "paseo", "--source", str(snapshot), "--dry-run").stdout)
    assert report["dry_run"] is True and report["agents"] == 0, report
    assert not (home / "data" / "pilsner.db").exists()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-agent-import-") as temp:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(temp).resolve())
    print("PASS: agent import aliases, owner-only admission, safe receipts, and keyed RPC")
