#!/usr/bin/env python3
"""Capture real terminal reconnect replay for the pinned xterm renderers."""

import base64
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import tty
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire
from service_journey import stop_owned_worker

ROWS, COLS = 4, 16
MODES = b"\x1b[>7u\x1b[?9001h\x1b[?1h\x1b[?2004h"
QUERY = b"\x1b[?u"
ORIGINAL = MODES + QUERY + b"\r\n".join([
    b"HARD-01",
    b"HISTORY:" + b"h" * 32,
    b"HARD-002",
    b"SEAM:" + b"s" * 35,
    b"\x1b[31mVIEW:" + b"v" * 21 + b"\x1b[0m",
    b"READY",
])
LIVE = b"\r\nLIVE-UPDATE"
ATTACH = "subscribe_terminal_response"


def encode(data):
    return base64.b64encode(data).decode("ascii")


def terminal_peer(ready):
    tty.setraw(sys.stdin.fileno())
    ready.touch()
    assert os.read(sys.stdin.fileno(), 1) == b"I"
    sys.stdout.buffer.write(ORIGINAL)
    sys.stdout.buffer.flush()
    reply = b""
    while len(reply) < 5:
        fragment = os.read(sys.stdin.fileno(), 5 - len(reply))
        assert fragment, "PTY closed before answering the keyboard mode query"
        reply += fragment
    assert reply == b"\x1b[?7u"
    assert os.read(sys.stdin.fileno(), 1) == b"L"
    sys.stdout.buffer.write(LIVE)
    sys.stdout.buffer.flush()
    assert os.read(sys.stdin.fileno(), 1) == b"E"


class TerminalWire(Wire):
    def __init__(self, listen, token, client, modern):
        self.capabilities = {
            "owned_subscriptions": True,
            "terminal_chunked_replay": modern,
            "terminal_reflowable_snapshot": modern,
        }
        self.last_frame = None
        super().__init__(listen, token, client)

    def _send_json(self, frame):
        if frame["type"] == "hello":
            frame = {**frame, "capabilities": self.capabilities}
        super()._send_json(frame)

    def _packet(self, deadline):
        while True:
            while len(self.buffer) < 2:
                self._fill(deadline)
            first, size = self.buffer[:2]
            assert first in (0x81, 0x82, 0x88, 0x89, 0x8A) and size < 128, "Unexpected WebSocket frame"
            header = 2
            if size in (126, 127):
                header = 4 if size == 126 else 10
                while len(self.buffer) < header:
                    self._fill(deadline)
                size = int.from_bytes(self.buffer[2:header], "big")
            assert size <= 512 * 1024, "Unexpectedly large terminal fixture frame"
            while len(self.buffer) < header + size:
                self._fill(deadline)
            payload = bytes(self.buffer[header:header + size])
            del self.buffer[:header + size]
            if first == 0x89:
                self._send(10, payload)
            elif first in (0x81, 0x82):
                return json.loads(payload) if first == 0x81 else payload
            elif first == 0x88:
                raise AssertionError("Terminal fixture socket closed")

    def _read(self, deadline):
        frame = self._packet(deadline)
        assert isinstance(frame, dict), "Unexpected terminal stream while waiting on JSON"
        self.last_frame = frame
        return frame

    def call(self, request, reply, **fields):
        request_id = uuid4().hex
        self.send(request, requestId=request_id, **fields)
        return self.receive(reply, request_id, timeout=15)

    def input(self, ident, text):
        self.send("terminal_input", terminalId=ident, message={"type": "input", "data": text})

    def attach(self, ident, restore):
        result = self.call("subscribe_terminal_request", ATTACH, terminalId=ident, restore={"mode": restore})
        assert result["error"] is None and result["terminalId"] == ident
        assert result["subscriptionId"] and 0 <= result["slot"] < 256
        return self.last_frame, result

    def binary(self, deadline, slot):
        while True:
            frame = self._packet(deadline)
            if isinstance(frame, bytes):
                assert len(frame) >= 2 and frame[1] == slot
                return frame

    def output(self, slot, expected):
        deadline = time.monotonic() + 15
        frames, data = [], bytearray()
        while len(data) < len(expected):
            frame = self.binary(deadline, slot)
            assert frame[0] == 1, "Expected terminal live output"
            frames.append(frame)
            data.extend(frame[2:])
            assert expected.startswith(data), "Live terminal bytes differed from fixture"
        return frames

    def replay(self, slot):
        deadline = time.monotonic() + 15
        first = self.binary(deadline, slot)
        if not self.capabilities["terminal_chunked_replay"]:
            assert first[0] == 5 and len(first) > 2
            return [first]
        assert first[0] == 6
        metadata = json.loads(first[2:])
        assert (metadata["rows"], metadata["cols"]) == (ROWS, COLS)
        assert metadata["retainedHistoryLines"] == 7
        frames = [first]
        for _ in range(8):
            frame = self.binary(deadline, slot)
            frames.append(frame)
            if frame[0] == 8:
                assert len(frame) == 2 and len(frames) > 2
                return frames
            assert frame[0] == 7 and len(frame) > 2
        raise AssertionError("Terminal replay did not end")


def exercise(binary, root):
    home, cwd = root / "home", root / "workspace"
    home.mkdir(mode=0o700)
    cwd.mkdir()
    ready = root / "ready"
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }))
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    try:
        with FixtureHost(binary, home, env) as daemon:
            worker = home / "runtime" / "worker.json"
            worker.parent.mkdir(parents=True, exist_ok=True)
            worker.parent.chmod(0o700)
            worker_bin = Path(binary).with_name("pilsner-terminal-worker")
            assert worker_bin.exists(), f"terminal worker binary missing: {worker_bin}"
            subprocess.run([str(worker_bin), "--launch", "--record", str(worker)], check=True, env=env)
            listen = daemon.start()["listen"]
            token = (home / "runtime/local-credential").read_text().strip()
            workspace = subprocess.run(
                [binary, "--home", home, "--json", "workspace", "create", cwd],
                env=env, capture_output=True, text=True, timeout=20,
            )
            assert workspace.returncode == 0, "Fixture workspace creation failed"
            ident = json.loads(workspace.stdout)["id"]
            client = uuid4().hex
            with TerminalWire(listen, token, client, True) as initial:
                create = initial.call("create_terminal_request", "create_terminal_response", workspaceId=ident,
                                      cwd=str(cwd), command=sys.executable,
                                      args=["-B", str(Path(__file__).resolve()), "--pty", str(ready)],
                                      size={"rows": ROWS, "cols": COLS}, name="Reflow fixture")
                assert create["error"] is None
                terminal = create["terminal"]["id"]
                deadline = time.monotonic() + 15
                while not ready.exists() and time.monotonic() < deadline:
                    time.sleep(.02)
                assert ready.exists(), "Fixture PTY did not enter raw mode"
                _, stream = initial.attach(terminal, "live")
                initial.input(terminal, "I")
                initial.output(stream["slot"], ORIGINAL)
                released = initial.call("subscription.release.request", "subscription.release.response",
                                        subscriptionId=stream["subscriptionId"])
                assert released["subscriptionId"] == stream["subscriptionId"]

            captures = {"rows": ROWS, "cols": COLS, "originalAnsi": encode(ORIGINAL), "liveAnsi": encode(LIVE)}
            with TerminalWire(listen, token, client, True) as modern, \
                 TerminalWire(listen, token, client, False) as legacy:
                streams = {}
                for name, peer in (("modern", modern), ("legacy", legacy)):
                    ack, info = peer.attach(terminal, "full-snapshot")
                    slot = info["slot"]
                    replay = peer.replay(slot)
                    restored = b"".join(frame[2:] for frame in replay if frame[0] in (5, 7))
                    assert b"\x1b[=7;1u" in restored and b"\x1b[?9001h" in restored
                    assert QUERY not in restored, "A reconnect must not replay a live mode query"
                    streams[name] = info
                    captures[name] = {"attach": ack, "replay": [encode(frame) for frame in replay]}
                assert streams["modern"]["subscriptionId"] != streams["legacy"]["subscriptionId"]
                modern.input(terminal, "L")
                for name, peer in (("modern", modern), ("legacy", legacy)):
                    live = peer.output(streams[name]["slot"], LIVE)
                    captures[name]["live"] = [encode(frame) for frame in live]
                modern.input(terminal, "E")
            assert token not in json.dumps(captures)
            return captures
    finally:
        stop_owned_worker(home / "runtime/worker.json")


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--pty":
        terminal_peer(Path(sys.argv[2]))
    else:
        assert len(sys.argv) in (2, 3), "Usage: terminal_reflow_journey.py PILSNER [CAPTURE_JSON]"
        with tempfile.TemporaryDirectory(prefix="pilsner-terminal-reflow-") as directory:
            result = exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
        if len(sys.argv) == 3:
            with Path(sys.argv[2]).open("x", encoding="utf-8") as output:
                json.dump(result, output)
        print("PASS: detached PTY reconnect replay and common live update")
