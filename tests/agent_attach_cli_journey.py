#!/usr/bin/env python3
"""Exercise scoped attachment, local interruption and the pinned detach wire."""
import base64
import concurrent.futures
import hashlib
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost


PINNED_ID = "12345678-abcd-1234-abcd-012345678901"
PRIVATE = "synthetic-private-remote-detail"


def provider(root):
    def read(expected):
        row = json.loads(sys.stdin.readline())
        assert row["type"] == expected, row
        return row

    def send(**fields):
        print(json.dumps(fields), flush=True)

    def reply(row, **data):
        send(type="response", id=row["id"], command=row["type"], success=True, data=data)

    def text(delta):
        send(type="message_update", assistantMessageEvent={"type": "text_delta", "delta": delta})

    reply(read("get_state"), sessionId="isolated-pi")
    prompt = read("prompt")
    reply(prompt)
    text("First reply. " if prompt["message"] == "hold" else prompt["message"])
    if prompt["message"] == "hold":
        deadline = time.monotonic() + 25
        while not (root / "release").exists():
            assert time.monotonic() < deadline
            time.sleep(.025)
        text("Final reply.")
    send(type="agent_end", messages=[{"role": "assistant", "stopReason": "stop"}])
    reply(read("get_session_stats"), contextUsage={"tokens": 1, "contextWindow": 100})


def pinned(listener, scenario, capability=True):
    def read_exact(stream, size):
        data = stream.read(size)
        assert len(data) == size
        return data

    with listener.accept()[0] as conn, conn.makefile("rb") as source:
        conn.settimeout(10)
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
            data = bytes(char ^ mask[i % 4] for i, char in enumerate(read_exact(source, size)))
            return json.loads(data)

        def send(kind, **payload):
            data = json.dumps({"type": "session", "message": {"type": kind, "payload": payload}}).encode()
            head = bytes([0x81, len(data)]) if len(data) < 126 else b"\x81\x7e" + len(data).to_bytes(2, "big")
            conn.sendall(head + data)

        hello = recv()
        assert hello["type"] == "hello" and hello["protocolVersion"] == 1
        send("status", status="server_info", protocolVersion=1, serverId="pinned-synthetic",
             features={"agentDetach": capability})
        incoming = recv()
        if scenario in ("no-capability", "wrong-host", "unverifiable-scope"):
            assert incoming is None
            return
        assert incoming["type"] == "session"
        query = incoming["message"]
        assert query["type"] == "fetch_agent_request" and query["agentId"] == "12345678"
        if scenario == "missing-agent":
            send("fetch_agent_response", requestId=query["requestId"], agent=None, error="Agent not found")
            assert recv() is None
            return
        who = "another-agent" if scenario == "unrelated-agent" else PINNED_ID
        send("fetch_agent_response", requestId=query["requestId"], agent={"id": who, "title": "Fixture"}, error=None)
        incoming = recv()
        if scenario == "unrelated-agent":
            assert incoming is None
            return
        mutation = incoming["message"]
        assert set(mutation) == {"agentId", "type", "requestId"}, mutation
        assert mutation["type"] == "agent.detach.request" and mutation["agentId"] == PINNED_ID
        # A valid but unrelated frame must not satisfy this request.
        send("agent.detach.response", requestId="someone-else", agentId=PINNED_ID, accepted=True, error=None)
        send("agent.detach.response", requestId=mutation["requestId"],
             agentId="other" if scenario == "unrelated-result" else PINNED_ID,
             accepted=scenario != "rejected", error=PRIVATE if scenario == "rejected" else None)
        assert recv() is None


def exercise(binary, root):
    home, checkout = root / "home", root / "checkout"
    home.mkdir(mode=0o700)
    checkout.mkdir()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"pi": {"command": sys.executable, "probe": False,
                             "args": ["-B", str(Path(__file__).resolve()), "--provider", str(root)]}},
    }))
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}

    def argv(*args):
        return [binary, "--home", home, *args]

    def call(*args, extra=None, fail=False):
        result = subprocess.run(argv(*args), cwd=checkout, env={**env, **(extra or {})},
                                capture_output=True, text=True, timeout=20)
        if fail:
            assert result.returncode == 1 and not result.stdout, (args, result)
            return result.stderr
        assert result.returncode == 0 and not result.stderr, (args, result)
        return result.stdout

    def raw(*args, **kwargs):
        return json.loads(call("--json", *args, **kwargs))

    def stream_rows(text):
        return [json.loads(line) for line in text.splitlines()]

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        workspace = raw("workspace", "create", checkout, "--name", "First")["id"]
        other = raw("workspace", "create", checkout, "--name", "Other")["id"]
        foreign = raw("run", "--workspace", other, "--provider", "pi", "--no-wait", "foreign-private")["id"]
        main = raw("run", "--workspace", workspace, "--provider", "pi", "--no-wait", "hold")["id"]
        scope = {"PILSNER_WORKSPACE_ID": workspace, "PILSNER_AGENT_SERVER_ID": endpoint["serverId"]}
        assert "ambiguous" in call("attach", "agt_", fail=True)
        assert "not found" in call("attach", foreign, extra=scope, fail=True)
        assert "different host" in call("attach", main, extra={**scope, "PILSNER_AGENT_SERVER_ID": "bad"}, fail=True)
        assert "could not resolve" in call("attach", main, extra={**scope, "PILSNER_AGENT_ID": foreign}, fail=True)
        assert raw("agent", "detach", main) == {"agentId": main, "status": "detached"}
        assert "unavailable over this SSH" in call("--host", "ssh://unused", "detach", main, fail=True)

        first, second = root / "first", root / "second"
        with first.open("w") as one, second.open("w") as two:
            streams = [
                subprocess.Popen(argv("attach", "agt_"), cwd=checkout, env={**env, **scope},
                                 stdout=one, stderr=subprocess.PIPE, text=True),
                subprocess.Popen(argv("--json", "agent", "attach", main[:-6]), cwd=checkout, env=env,
                                 stdout=two, stderr=subprocess.PIPE, text=True),
            ]
        try:
            deadline = time.monotonic() + 10
            while "First reply." not in first.read_text() or "First reply." not in second.read_text():
                assert all(process.poll() is None for process in streams) and time.monotonic() < deadline
                time.sleep(.05)
            streams[0].send_signal(signal.SIGINT)
            _, errors = streams[0].communicate(timeout=8)
            assert streams[0].returncode == 0 and not errors
            assert streams[1].poll() is None
            assert raw("wait", main, "--timeout", "1")["status"] == "timeout"
            (root / "release").touch()
            _, errors = streams[1].communicate(timeout=10)
            assert streams[1].returncode == 0 and not errors
            rows = stream_rows(second.read_text())
            assert all(row["agentId"] == main for row in rows)
            assert [row["seq"] for row in rows] == sorted({row["seq"] for row in rows})
            assert [row["data"]["text"] for row in rows if row["kind"] == "text_delta"] == [
                "First reply. ", "Final reply.",
            ]
            assert first.read_text() == "First reply. "
            assert raw("wait", main)["status"] == "idle"
            assert call("agent", "attach", main, extra={"PILSNER_AGENT_ID": main}) == "First reply. Final reply.\n"
        finally:
            for process in streams:
                if process.poll() is None:
                    process.kill()
                    process.communicate(timeout=5)
        print("PASS: scoped prefix attach, raw stream compatibility and local Ctrl+C leaves agent and other view running")

    def detach(scenario, *args, extra=None, fail=False):
        with socket.create_server(("127.0.0.1", 0)) as listener:
            listener.settimeout(10)
            with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
                peer = pool.submit(pinned, listener, scenario, scenario != "no-capability")
                port = listener.getsockname()[1]
                result = call("--host", f"ws://127.0.0.1:{port}/ws", *args, extra={
                    "PILSNER_PASSWORD": "fixture-password", **(extra or {}),
                }, fail=fail)
                peer.result(timeout=10)
                return result

    assert json.loads(detach("accepted", "agent", "detach", "12345678", "-o", "json")) == {
        "agentId": PINNED_ID, "status": "detached",
    }
    assert detach("accepted", "detach", "12345678", "-q") == PINNED_ID + "\n"
    assert "does not support" in detach("no-capability", "detach", "12345678", fail=True)
    missing = detach("missing-agent", "detach", "12345678", "-o", "json", fail=True)
    assert json.loads(missing)["error"]["code"] == "AGENT_NOT_FOUND"
    assert "unrelated agent" in detach("unrelated-agent", "detach", "12345678", fail=True)
    assert "unrelated detach" in detach("unrelated-result", "detach", "12345678", fail=True)
    refused = detach("rejected", "detach", "12345678", "-o", "json", fail=True)
    assert json.loads(refused)["error"]["code"] == "DETACH_FAILED" and PRIVATE not in refused
    assert "different host" in detach("wrong-host", "detach", "12345678", fail=True,
                                      extra={"PILSNER_WORKSPACE_ID": "ws", "PILSNER_AGENT_SERVER_ID": "other"})
    assert "cannot verify the launch workspace" in detach(
        "unverifiable-scope", "detach", "12345678", fail=True,
        extra={"PILSNER_WORKSPACE_ID": "ws", "PILSNER_AGENT_SERVER_ID": "pinned-synthetic"},
    )
    print("PASS: capability-gated pinned detach frame, correlated acceptance, closed legacy and scope paths")


if __name__ == "__main__":
    if len(sys.argv) > 2 and sys.argv[1] == "--provider":
        assert sys.argv[3:] == ["--mode", "rpc"]
        provider(Path(sys.argv[2]))
    elif len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="pilsner-attach-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
