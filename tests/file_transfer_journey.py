#!/usr/bin/env python3
"""Exercise large workspace reads on a disposable loopback WebSocket."""

import argparse
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

MIB = 1024 * 1024
MAX_CHUNK = 64 * 1024
BEGIN, CHUNK, END = 0x10, 0x11, 0x12
DEADLINE = 60


class BinaryWire(Wire):
    def _send_json(self, frame):
        if frame["type"] == "hello":
            frame["capabilities"] = {"binary_chunking_v1": True}
        super()._send_json(frame)

    def _read(self, deadline):
        def ensure(length):
            while len(self.buffer) < length:
                self._fill(deadline)

        while True:
            ensure(2)
            code, length = self.buffer[:2]
            assert code in (0x81, 0x82, 0x89, 0x8A), f"Unexpected WebSocket frame opcode {code}"
            assert length < 128, "Server sent a masked WebSocket frame"
            header = 2
            if length in (126, 127):
                header = 4 if length == 126 else 10
                ensure(header)
                length = int.from_bytes(self.buffer[2:header], "big")
            frame_limit = MAX_CHUNK + 257 if code == 0x82 else 8 * MIB
            assert length <= frame_limit, "Server exceeded the fixture's frame budget"
            ensure(header + length)
            body = bytes(self.buffer[header:header + length])
            del self.buffer[:header + length]
            if code == 0x89:
                self._send(10, body)
            elif code == 0x81:
                return json.loads(body)
            elif code == 0x82:
                return {"type": "binary", "body": body}


def unpack(body):
    assert len(body) >= 2
    opcode, id_size = body[:2]
    assert 0 < id_size <= len(body) - 2
    request = body[2:2 + id_size].decode("ascii")
    data = body[2 + id_size:]
    if opcode == BEGIN:
        assert len(data) >= 2 and int.from_bytes(data[:2], "big") == len(data) - 2
        data = json.loads(data[2:])
    elif opcode == CHUNK:
        assert 0 < len(data) <= MAX_CHUNK, "Transfer exceeded the chunk budget"
    else:
        assert opcode == END and not data, "Unexpected file transfer opcode or end body"
    return request, opcode, data


def start(wire, workspace, request, path, cap=64 * MIB, revision=None):
    fields = {"ifRevision": revision} if revision else {}
    wire.send("file_explorer_request", cwd=str(workspace), path=path, mode="file", acceptBinary=True,
              maxBytes=cap, requestId=request, **fields)


def explorer(frame):
    if frame.get("message", {}).get("type") == "file_explorer_response":
        return frame["message"]["payload"]
    return None


def metadata(data, size):
    assert data["size"] == size and data["mime"] == "application/octet-stream"
    assert data["encoding"] == "binary" and data["revision"]
    assert datetime.fromisoformat(data["modifiedAt"]).utcoffset() is not None


def collect(wire, expected, ping=False):
    transfers = {}
    done = {}
    seen_pong = not ping
    deadline = time.monotonic() + DEADLINE
    while len(done) < len(expected) or not seen_pong:
        frame = wire._read(deadline)
        if frame["type"] != "binary":
            reply = explorer(frame)
            assert reply is None or reply.get("requestId") not in expected, "Read failed before FileEnd"
            message = frame.get("message", {})
            if message.get("type") == "pong" and message["payload"]["requestId"] == "during-reads":
                seen_pong = True
            continue
        request, opcode, data = unpack(frame["body"])
        assert request in expected and request not in done, "Unexpected transfer identity"
        if opcode == BEGIN:
            assert request not in transfers
            metadata(data, len(expected[request]))
            transfers[request] = (data, hashlib.sha256(), 0)
        else:
            meta, digest, size = transfers[request]
            if opcode == CHUNK:
                digest.update(data)
                transfers[request] = (meta, digest, size + len(data))
            else:
                assert size == meta["size"] and digest.digest() == hashlib.sha256(expected[request]).digest()
                done[request] = meta
    return done


def json_reply(wire, workspace, request, path):
    deadline = time.monotonic() + DEADLINE
    while True:
        frame = wire._read(deadline)
        assert frame["type"] != "binary", "Expected a JSON reply before any binary data"
        reply = explorer(frame)
        if reply and reply["requestId"] == request:
            assert reply["cwd"] == str(workspace) and reply["path"] == path and reply["mode"] == "file"
            assert reply["file"] is None and reply["directory"] is None
            return reply


def exercise(binary, root, baseline):
    home, workspace = root / "home", root / "workspace"
    for directory in (home, workspace):
        directory.mkdir(mode=0o700)
    env = {"HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1", "TOKIO_WORKER_THREADS": "2"}
    config = home / "config.json"
    config.write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }), encoding="utf-8")
    config.chmod(0o600)
    # Independent fixtures with distinguishable bytes and non-aligned tails.
    small = b"small\x00\xff"
    first = bytes(range(256)) * (9 * MIB // 256) + b"first"
    second = bytes(reversed(range(256))) * (10 * MIB // 256) + b"second"
    for path, data in [("small.bin", small), ("first.bin", first), ("second.bin", second)]:
        (workspace / path).write_bytes(data)
    literal = workspace / "image \u041c\u043e\u0438%20file.bin"
    literal.write_bytes(small)
    sibling = root / "workspace-sibling"
    sibling.mkdir(mode=0o700)
    outside = sibling / "outside.bin"
    outside.write_bytes(small)
    (workspace / "link.bin").symlink_to(outside)
    reserved = workspace / ".pilsner-copy-private"
    reserved.write_bytes(small)
    refused = [
        str(outside),
        f"{workspace}/../workspace-sibling/outside.bin",
        str(workspace / "link.bin"),
        str(reserved),
    ]

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        for checkout in (workspace, sibling):
            result = subprocess.run([binary, "--home", home, "--json", "workspace", "create", checkout],
                                    cwd=checkout, env=env, capture_output=True, timeout=60)
            assert result.returncode == 0 and json.loads(result.stdout)["id"], "Fixture workspace registration failed"
        token = (home / "runtime/local-credential").read_text().strip()

        # acceptBinary alone cannot opt a legacy connection into binary frames.
        with Wire(endpoint["listen"], token, "transfer-legacy") as wire:
            start(wire, workspace, "legacy", "small.bin")
            reply = wire.receive("file_explorer_response", "legacy", timeout=DEADLINE)
            assert reply["error"] is None and reply["file"]["encoding"] == "none"
            assert reply["file"]["size"] == len(small)
            start(wire, workspace, "legacy-large", "first.bin")
            reply = wire.receive("file_explorer_response", "legacy-large", timeout=DEADLINE)
            assert reply["file"] is None and "large" in reply["error"].lower()
            if not baseline:
                start(wire, workspace, "legacy-absolute", str(literal))
                reply = wire.receive("file_explorer_response", "legacy-absolute", timeout=DEADLINE)
                assert reply["error"] is None and reply["path"] == literal.name
                assert reply["file"]["size"] == len(small)
                for index, path in enumerate(refused):
                    request = f"legacy-refuse-{index}"
                    start(wire, workspace, request, path)
                    reply = wire.receive("file_explorer_response", request, timeout=DEADLINE)
                    assert reply["error"] and reply["file"] is None

        with BinaryWire(endpoint["listen"], token, "transfer-journey") as wire:
            start(wire, workspace, "small", "small.bin")
            collect(wire, {"small": small})
            if baseline:
                start(wire, workspace, "old-cap", "first.bin")
                assert "large" in json_reply(wire, workspace, "old-cap", "first.bin")["error"].lower()
                print("PASS: baseline binary control and legacy large-file refusal")
                return
            start(wire, workspace, "absolute", str(literal))
            absolute = collect(wire, {"absolute": small})["absolute"]
            assert absolute["fileName"] == literal.name
            start(wire, workspace, "absolute-same", str(literal), revision=absolute["revision"])
            unchanged = json_reply(wire, workspace, "absolute-same", literal.name)
            assert unchanged["error"] is None and unchanged["notModified"] is True
            for index, path in enumerate(refused):
                request = f"refuse-{index}"
                start(wire, workspace, request, path)
                assert json_reply(wire, workspace, request, path)["error"]
            start(wire, workspace, "cap", "first.bin", cap=8 * MIB)
            assert json_reply(wire, workspace, "cap", "first.bin")["error"]
            start(wire, workspace, "one", "first.bin")
            start(wire, workspace, "two", "second.bin")
            wire.send("ping", requestId="during-reads", clientSentAt=0)
            meta = collect(wire, {"one": first, "two": second}, ping=True)["one"]
            start(wire, workspace, "same", "first.bin", revision=meta["revision"])
            unchanged = json_reply(wire, workspace, "same", "first.bin")
            assert unchanged["error"] is None and unchanged["notModified"] is True
            assert unchanged["revision"] == meta["revision"] and unchanged["size"] == len(first)

        with BinaryWire(endpoint["listen"], token, "transfer-abort") as wire:
            start(wire, workspace, "aborted", "first.bin")
            deadline = time.monotonic() + DEADLINE
            for expected in (BEGIN, CHUNK):
                while (frame := wire._read(deadline))["type"] != "binary":
                    assert explorer(frame) is None, "Interrupted read failed before the test closed the socket"
                request, opcode, _ = unpack(frame["body"])
                assert (request, opcode) == ("aborted", expected)
            # Context exit disconnects without draining the remaining chunks.

        with BinaryWire(endpoint["listen"], token, "transfer-recovery") as wire:
            start(wire, workspace, "recovered", "first.bin")
            assert collect(wire, {"recovered": first})["recovered"]["revision"] == meta["revision"]
            changed = first + b"changed"
            (workspace / "first.bin").write_bytes(changed)
            start(wire, workspace, "changed", "first.bin", revision=meta["revision"])
            assert collect(wire, {"changed": changed})["changed"]["revision"] != meta["revision"]

        shrink = workspace / "shrink.bin"
        with shrink.open("wb") as file:
            file.truncate(63 * MIB)
        with BinaryWire(endpoint["listen"], token, "transfer-truncation") as wire:
            # Force backpressure, so the daemon cannot write an entire sparse fixture before truncation.
            wire.sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 32 * 1024)
            start(wire, workspace, "shrink", "shrink.bin")
            deadline = time.monotonic() + DEADLINE
            while (frame := wire._read(deadline))["type"] != "binary":
                assert explorer(frame) is None, "Truncation fixture failed before FileBegin"
            request, opcode, data = unpack(frame["body"])
            assert (request, opcode) == ("shrink", BEGIN) and data["size"] == 63 * MIB
            os.truncate(shrink, 0)
            while True:
                frame = wire._read(deadline)
                if frame["type"] == "binary":
                    request, opcode, _ = unpack(frame["body"])
                    assert (request, opcode) == ("shrink", CHUNK), "Truncated transfer emitted FileEnd"
                    continue
                reply = explorer(frame)
                if reply and reply["requestId"] == "shrink":
                    assert reply["error"] and reply["file"] is None and reply["directory"] is None
                    break
            start(wire, workspace, "after-error", "small.bin")
            collect(wire, {"after-error": small})
    print("PASS: large binary reads, revisions, concurrent requests, disconnect and truncation recovery")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--expect-legacy-cap", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-file-transfer-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.expect_legacy_cap)
