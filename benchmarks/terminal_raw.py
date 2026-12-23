"""Measure the browser's text terminal input route without a renderer."""

import json
import shlex
import socket
import sys
import time
from uuid import uuid4

from mcp_voice_journey import Wire


class RawWire(Wire):
    """Extend the local text fixture to accept terminal output frames."""

    def _read(self, deadline):
        def ensure(size):
            while len(self.buffer) < size:
                self._fill(deadline)

        while True:
            ensure(2)
            first, size = self.buffer[:2]
            assert first in (0x81, 0x82, 0x88, 0x89, 0x8a) and size < 128
            header = 2
            if size in (126, 127):
                header = 4 if size == 126 else 10
                ensure(header)
                size = int.from_bytes(self.buffer[2:header], "big")
            assert size <= 8 * 1024 * 1024
            ensure(header + size)
            data = bytes(self.buffer[header:header + size])
            del self.buffer[:header + size]
            if first == 0x89:
                self._send(10, data)
            elif first == 0x81:
                return json.loads(data)
            elif first == 0x82:
                return data
            else:
                assert first != 0x88, "Terminal probe socket closed"

    def expect_output(self, slot, expected):
        deadline = time.monotonic() + 5
        offset = 0
        while offset < len(expected):
            frame = self._read(deadline)
            if isinstance(frame, dict):
                kind = frame.get("message", {}).get("type")
                assert kind not in ("error", "rpc_error", "terminal_stream_exit"), kind
                continue
            assert frame[:2] == bytes((1, slot)), "Unexpected terminal output slot or opcode"
            chunk = frame[2:]
            assert chunk and expected[offset:].startswith(chunk), "Missing, duplicated or corrupt echo"
            offset += len(chunk)


def measure(root, endpoint, count, streams):
    token = (root / "home/runtime/local-credential").read_text().strip()
    samples = []
    warmups = 8
    with RawWire(endpoint["listen"], token, str(uuid4())) as wire:
        assert wire.server_info["serverId"] == endpoint["serverId"]
        wire.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        request = str(uuid4())
        # Hold pulse.py until subscribed so the READY marker must arrive as live output.
        command = ("stty -echo && : > pulse-input-ready || exit; IFS= read -r sync || exit; exec "
                   + shlex.join([sys.executable, "-I", "-B", "pulse.py"]))
        wire.send("create_terminal_request", requestId=request, cwd=str(root / "Timing"),
                  command="/bin/sh", args=["-c", command])
        # A fresh host publishes its endpoint before the terminal worker has
        # necessarily completed its first spawn. Keep benchmark setup bounded
        # separately from the latency samples instead of treating that startup
        # window as a terminal round-trip failure.
        terminal_id = wire.receive("create_terminal_response", request, timeout=30)["terminal"]["id"]
        request = str(uuid4())
        wire.send("subscribe_terminal_request", requestId=request, terminalId=terminal_id,
                  restore={"mode": "live"})
        subscription = wire.receive("subscribe_terminal_response", request)
        assert subscription["terminalId"] == terminal_id and subscription["error"] is None
        slot = subscription["slot"]

        def input_frame(key):
            return json.dumps({"type": "session", "message": {
                "type": "terminal_input", "terminalId": terminal_id,
                "message": {"type": "input", "data": key},
            }}).encode("utf-8")

        ready = root / "Timing/pulse-input-ready"
        deadline = time.monotonic() + 5
        while not ready.exists():
            if time.monotonic() >= deadline:
                raise TimeoutError("Terminal probe did not disable shell echo")
            time.sleep(.01)
        wire._send(1, input_frame("\r"))
        wire.expect_output(slot, b"PULSE_READY\r\n")
        if streams:
            (root / "begin").touch(exist_ok=False)
            time.sleep(.75)
        for index in range(warmups + count):
            # Approximate the browser's inter-key cadence without any frame clock.
            gap_ms = 35 + (index * 7) % 17
            time.sleep(gap_ms / 1000)
            if index == warmups:
                (root / "measuring").write_text(str(time.monotonic_ns()))
            key = "qwertyuiopasdfghjklzxcvbnm"[index % 26]
            outbound = input_frame(key)
            expected = f"K{index:05d}:{key};\r\n".encode("ascii")
            started = time.monotonic_ns()
            wire._send(1, outbound)
            wire.expect_output(slot, expected)
            elapsed_ms = (time.monotonic_ns() - started) / 1e6
            if index >= warmups:
                samples.append({"gapMs": gap_ms, "roundTripMs": elapsed_ms})
        (root / "measured").write_text(str(time.monotonic_ns()))
        wire._send(1, input_frame("0"))
        wire.expect_output(slot, b"PULSE_DONE\r\n")
        if streams:
            time.sleep(.35)
            (root / "end").touch(exist_ok=False)
    return {"client": "raw-websocket", "streams": streams, "warmups": warmups, "samples": samples}
