#!/usr/bin/env python3
"""Exercise scoped MCP speech and pinned voice frames over local WebSockets."""

import argparse
import base64
from contextlib import contextmanager
import hashlib
import io
import json
import os
from pathlib import Path
import select
import socket
import struct
import subprocess
import sys
import tempfile
import time
from uuid import uuid4
import wave

from mcp_fixture import FixtureHost


VOICE_INBOUND = {"set_voice_mode", "audio_played", "abort_request"}
VOICE_OUTBOUND = {"set_voice_mode_response", "audio_output"}


class Wire:
    """Small client for the unfragmented text frames sent by the local fixture."""

    capture_inbound = VOICE_INBOUND
    capture_outbound = VOICE_OUTBOUND

    def __init__(self, listen, token, client_id, capture=None, *, owned=False, all_providers=False,
                 origin=None, extra_capabilities=None, auth=None, client_type="browser"):
        host, port = listen.split(":")
        assert host == "127.0.0.1"
        self.sock = socket.create_connection((host, int(port)), timeout=5)
        self.buffer = bytearray()
        self.capture = capture
        try:
            key = base64.b64encode(os.urandom(16)).decode("ascii")
            origin_header = "" if origin is None else f"Origin: {origin}\r\n"
            self.sock.sendall((
                f"GET /ws HTTP/1.1\r\nHost: {listen}\r\n"
                "Upgrade: websocket\r\nConnection: Upgrade\r\n"
                f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n"
                f"{origin_header}\r\n"
            ).encode("ascii"))
            deadline = time.monotonic() + 5
            while b"\r\n\r\n" not in self.buffer:
                assert len(self.buffer) < 8192
                self._fill(deadline)
            header, _, rest = bytes(self.buffer).partition(b"\r\n\r\n")
            self.buffer = bytearray(rest)
            expected = base64.b64encode(hashlib.sha1(
                (key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode("ascii")
            ).digest())
            assert header.startswith(b"HTTP/1.1 101 "), header
            headers = dict((name.lower(), value.strip())
                           for name, value in (line.split(b":", 1) for line in header.split(b"\r\n")[1:]))
            assert headers[b"sec-websocket-accept"] == expected, header
            capabilities = dict(extra_capabilities or {})
            if owned:
                capabilities["owned_subscriptions"] = True
            if all_providers:
                capabilities["all_providers"] = True
            self._send_json({
                "type": "hello", "protocolVersion": 1, "clientId": client_id,
                "clientType": client_type, "auth": auth or {"kind": "localCredential", "token": token},
                **({"capabilities": capabilities} if capabilities else {}),
            })
            self.server_info = self.receive("status")
            assert self.server_info["status"] == "server_info"
        except BaseException:
            self.close()
            raise

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def close(self):
        self.sock.close()

    def _fill(self, deadline):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("WebSocket deadline reached")
        self.sock.settimeout(remaining)
        packet = self.sock.recv(65536)
        assert packet, "Fixture WebSocket closed unexpectedly"
        self.buffer.extend(packet)

    def _send(self, opcode, data):
        size = len(data)
        assert size < 65536
        length = bytes([0x80 | size]) if size < 126 else b"\xfe" + struct.pack("!H", size)
        mask = os.urandom(4)
        self.sock.settimeout(5)
        self.sock.sendall(bytes([0x80 | opcode]) + length + mask +
                          bytes(byte ^ mask[i % 4] for i, byte in enumerate(data)))

    def _send_json(self, frame):
        self._send(1, json.dumps(frame).encode("utf-8"))

    def _read(self, deadline):
        def ensure(size):
            while len(self.buffer) < size:
                self._fill(deadline)

        while True:
            ensure(2)
            first, size = self.buffer[:2]
            assert first in (0x81, 0x88, 0x89, 0x8a) and size < 128, (first, size)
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
            else:
                assert first != 0x88, f"Fixture WebSocket rejected or closed: {data!r}"

    def send(self, kind, /, **fields):
        frame = {"type": "session", "message": {"type": kind, **fields}}
        self._send_json(frame)
        if self.capture is not None and kind in self.capture_inbound:
            self.capture.append(["inbound", frame])

    def receive(self, kind, request_id=None, timeout=5, *, reject_unexpected=()):
        deadline = time.monotonic() + timeout
        while True:
            frame = self._read(deadline)
            assert frame["type"] != "hello.rejected", frame
            if frame["type"] != "session":
                continue
            message = frame["message"]
            if self.capture is not None and message["type"] in self.capture_outbound:
                self.capture.append(["outbound", frame])
            body = message.get("payload", {})
            if message["type"] == kind and (request_id is None or body.get("requestId") == request_id):
                return body
            assert message["type"] != "audio_output", "Received audio on an unrelated socket"
            assert message["type"] not in reject_unexpected, f"Unexpected {message['type']} frame"
            assert request_id is None or body.get("requestId") != request_id, message

    def mode(self, agent, enabled, *, accepted=True):
        request = str(uuid4())
        self.send("set_voice_mode", agentId=agent, enabled=enabled, requestId=request)
        result = self.receive("set_voice_mode_response", request)
        assert result["accepted"] is accepted, result
        if accepted:
            assert result["enabled"] is enabled and result["error"] is None, result
            if enabled:
                assert result["agentId"] == agent, result

    def playback(self, child):
        # The synth may take up to 15 seconds after MCP and CLI startup.
        # Surface early MCP failures rather than reporting a socket timeout.
        deadline = time.monotonic() + 35
        while not self.buffer and not select.select([self.sock], [], [], 0.1)[0]:
            if child.poll() is not None:
                raise AssertionError(f"Speech ended before audio output: {response(child)}")
            if time.monotonic() >= deadline:
                raise TimeoutError("Speech remained pending without an audio frame")
        body = self.receive("audio_output", timeout=max(1, deadline - time.monotonic()))
        assert body["format"] == "wav" and body["isVoiceMode"] is True, body
        assert isinstance(body["id"], str) and body["id"], body
        with wave.open(io.BytesIO(base64.b64decode(body["audio"], validate=True)), "rb") as wav:
            assert (wav.getnchannels(), wav.getsampwidth(), wav.getframerate()) == (1, 2, 8000)
            assert wav.readframes(wav.getnframes()) == b"\x01\x00" * 800
        return body["id"], body["audio"]

    def assert_no_audio(self):
        request = str(uuid4())
        self.send("ping", requestId=request)
        self.receive("pong", request)
        try:
            self.receive("audio_output", timeout=0.2)
        except TimeoutError:
            return
        raise AssertionError("Received voice audio on an unrelated socket")


def write_executable(path, script):
    path.write_text(f"#!{sys.executable}\n" + script, encoding="utf-8")
    path.chmod(0o700)


@contextmanager
def mcp_request(argv, env, method, params):
    requests = [
        {"id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "voice-fixture", "version": "1"},
        }},
        {"method": "notifications/initialized"},
        {"id": 2, "method": method, "params": params},
    ]
    with subprocess.Popen(argv, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, text=True) as child:
        try:
            child.stdin.writelines(json.dumps({"jsonrpc": "2.0", **row}) + "\n" for row in requests)
            child.stdin.close()
            child.stdin = None
            yield child
        finally:
            if child.poll() is None:
                child.kill()
                child.wait(timeout=5)


def response(child, timeout=20):
    out, err = child.communicate(timeout=timeout)
    assert child.returncode == 0, err
    replies = [json.loads(line) for line in out.splitlines()]
    assert [row["id"] for row in replies] == [1, 2], replies
    assert replies[0]["result"]["protocolVersion"] == "2025-06-18", replies[0]
    return replies[1]


def assert_error(reply):
    assert "error" in reply or reply["result"].get("isError") is True, reply


def assert_pending(child):
    try:
        child.wait(timeout=0.25)
    except subprocess.TimeoutExpired:
        return
    raise AssertionError(f"Speech completed without the matching playback acknowledgment: {response(child)}")


def assert_spoken(child):
    reply = response(child)
    assert not reply["result"].get("isError"), reply
    assert reply["result"]["structuredContent"] == {"ok": True}, reply


def validate_voice_frames(capture, codec):
    validator = (Path(__file__).resolve().parents[1]
                 / "apps/workspace/scripts/test-support/voice-frames.mjs")
    subprocess.run(["node", validator, codec], input=json.dumps(capture),
                   text=True, check=True, timeout=30)


def exercise(binary, root, codec=None):
    mcp = binary.with_name("pilsner-mcp")
    assert mcp.is_file(), "Build pilsner-mcp alongside the CLI"
    home = root / "host"
    workspace_path, other_path = root / "workspace", root / "other"
    home.mkdir(mode=0o700)
    workspace_path.mkdir()
    other_path.mkdir()
    env = {key: val for key, val in os.environ.items() if key in {"PATH", "LANG", "TMPDIR"}}
    env.update(HOME=str(root), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

    synth, synth_audit = root / "synth", root / "synth.jsonl"
    write_executable(synth, """import hashlib, io, json, sys, wave
from pathlib import Path
text = sys.stdin.buffer.read()
with Path(sys.argv[1]).open("a", encoding="utf-8") as out:
    out.write(json.dumps({"args": sys.argv[1:], "digest": hashlib.sha256(text).hexdigest()}) + "\\n")
audio = io.BytesIO()
with wave.open(audio, "wb") as wav:
    wav.setparams((1, 2, 8000, 0, "NONE", "not compressed"))
    wav.writeframes(b"\\x01\\x00" * 800)
sys.stdout.buffer.write(audio.getvalue())
""")

    cli_shim, cli_audit = root / "cli", root / "cli.jsonl"
    cli_audit.touch()
    write_executable(cli_shim, f"""import json, os, sys
with open({str(cli_audit)!r}, "a", encoding="utf-8") as out:
    out.write(json.dumps(sys.argv[1:]) + "\\n")
os.execv({str(binary)!r}, [{str(binary)!r}, *sys.argv[1:]])
""")

    provider = Path(__file__).resolve().parents[1] / "apps/workspace/scripts/test-support/options-provider.py"
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "voice": {"executable": str(synth), "args": [str(synth_audit)]},
        "providers": {
            "codex": {"command": sys.executable, "args": ["-B", str(provider), str(root)], "probe": True},
            **{name: {"disabled": True} for name in ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }), encoding="utf-8")

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args],
                                cwd=root, env=env, capture_output=True, text=True, timeout=20)
        assert result.returncode == 0, (args, result.stderr)
        return json.loads(result.stdout)

    def request(method, params, workspace, agent=None, *, voice=True):
        argv = [mcp, "--home", home, "--cli", cli_shim, "--workspace-id", workspace]
        if agent is not None:
            argv += ["--agent-id", agent]
        if voice:
            argv += ["--voice-tools"]
        return mcp_request(argv, env, method, params)

    def speak(arguments, workspace, agent=None, *, voice=True):
        return request("tools/call", {"name": "speak", "arguments": arguments},
                       workspace, agent, voice=voice)

    def call_speak(*args, **kwargs):
        with speak(*args, **kwargs) as child:
            return response(child)

    def create_agent(workspace, title):
        return cli("rpc", "agent.create", json.dumps({
            "workspaceId": workspace, "provider": "codex", "title": title,
        }))["id"]

    # Unique markers let the fixture detect leakage without using user data.
    marker = f"private-speech-{uuid4().hex}"
    phrases = {
        name: f"{marker} {name} \u00e9"
        for name in ("played", "aborted", "after abort", "disabled", "lost", "reattached")
    }
    emitted = []
    capture = [] if codec is not None else None
    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        workspace = cli("--key", "voice-workspace", "workspace", "create", workspace_path)["id"]
        other_workspace = cli("--key", "unrelated-workspace", "workspace", "create", other_path)["id"]
        agent = create_agent(workspace, "Voice fixture")
        other_agent = create_agent(other_workspace, "Unrelated agent")

        for voice, caller, exposed in ((False, agent, False), (True, None, False), (True, agent, True)):
            with request("tools/list", {}, workspace, caller, voice=voice) as child:
                tools = {row["name"]: row for row in response(child)["result"]["tools"]}
            assert ("speak" in tools) == exposed
            if exposed:
                schema = tools["speak"]["inputSchema"]
                assert schema["required"] == ["text"] and schema["properties"]["text"]["type"] == "string"
            else:
                assert_error(call_speak({"text": marker}, workspace, caller, voice=voice))

        assert_error(call_speak({"text": marker}, workspace, agent))
        token = (home / "runtime/local-credential").read_text(encoding="utf-8").strip()
        client_id = str(uuid4())

        def connect():
            return Wire(endpoint["listen"], token, client_id, capture)

        with connect() as owner, connect() as unrelated:
            owner.mode(agent, True)
            unrelated.mode(agent, True, accepted=False)
            unrelated.mode(other_agent, True)
            oversized = "\U0001f680" * 2001  # 4,002 UTF-16 code units.
            for arguments in ({}, {"text": 1}, {"text": " \t\n "}, {"text": oversized}):
                assert_error(call_speak(arguments, workspace, agent))
            assert_error(call_speak({"text": marker}, other_workspace, agent))
            assert not synth_audit.exists(), "Invalid or unowned speech invoked the synthesizer"

            with speak({"text": f"  {phrases['played']}\n"}, workspace, agent) as child:
                playback_id, audio = owner.playback(child)
                emitted.append(audio)
                unrelated.assert_no_audio()
                assert_pending(child)
                unrelated.send("audio_played", id=playback_id)
                unrelated.assert_no_audio()
                assert_pending(child)
                owner.send("audio_played", id=str(uuid4()))
                assert_pending(child)
                owner.send("audio_played", id=playback_id)
                assert_spoken(child)

            with speak({"text": phrases["aborted"]}, workspace, agent) as child:
                aborted_id, audio = owner.playback(child)
                emitted.append(audio)
                owner.send("abort_request")
                assert_error(response(child))

            # Aborting playback keeps the socket's voice mode bound to the same agent.
            with speak({"text": phrases["after abort"]}, workspace, agent) as child:
                next_id, audio = owner.playback(child)
                emitted.append(audio)
                assert next_id != aborted_id
                owner.send("audio_played", id=aborted_id)
                assert_pending(child)
                owner.send("audio_played", id=next_id)
                assert_spoken(child)

            with speak({"text": phrases["disabled"]}, workspace, agent) as child:
                _, audio = owner.playback(child)
                emitted.append(audio)
                owner.mode(agent, False)
                assert_error(response(child))
            assert_error(call_speak({"text": marker}, workspace, agent))
            unrelated.assert_no_audio()

            owner.mode(agent, True)
            with speak({"text": phrases["lost"]}, workspace, agent) as child:
                stale_id, audio = owner.playback(child)
                emitted.append(audio)
                owner.close()
                assert_error(response(child))

            with connect() as reconnected:
                assert_error(call_speak({"text": marker}, workspace, agent))
                reconnected.mode(agent, True)
                with speak({"text": phrases["reattached"]}, workspace, agent) as child:
                    fresh_id, audio = reconnected.playback(child)
                    emitted.append(audio)
                    assert fresh_id != stale_id
                    reconnected.send("audio_played", id=stale_id)
                    assert_pending(child)
                    reconnected.send("audio_played", id=fresh_id)
                    assert_spoken(child)
                unrelated.assert_no_audio()

    records = [json.loads(line) for line in synth_audit.read_text(encoding="utf-8").splitlines()]
    assert records == [
        {"args": [str(synth_audit)], "digest": hashlib.sha256(phrase.encode("utf-8")).hexdigest()}
        for phrase in phrases.values()
    ], records
    assert marker not in cli_audit.read_text(encoding="utf-8"), "Speech text leaked into CLI argv"
    host_log = daemon.log.read_text(encoding="utf-8")
    assert marker not in host_log, "Speech text leaked into daemon output"
    assert all(audio not in host_log for audio in emitted), "Speech audio leaked into daemon output"
    if capture is not None:
        validate_voice_frames(capture, codec)
    print("MCP voice: opt-in, input bounds, exclusive playback, cancellation, reconnect and privacy passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--voice-codec", type=Path, metavar="MESSAGES_JS",
                        help="validate captured frames using Node and the built protocol dist/messages.js")
    args = parser.parse_args()
    if args.voice_codec is not None and not args.voice_codec.is_file():
        parser.error("--voice-codec must point to the built protocol dist/messages.js")
    with tempfile.TemporaryDirectory(prefix="pilsner-mcp-voice-") as temp:
        exercise(args.binary.resolve(), Path(temp).resolve(), args.voice_codec)
