#!/usr/bin/env python3
"""Exercise authenticated live voice against a disposable daemon and synthetic PCM."""

import argparse
import base64
import json
import math
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from dictation_journey import audit_records, live, wait_until
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire, write_executable


ROOT = Path(__file__).resolve().parents[1]
RATE = 16000
FORMAT = "audio/pcm;rate=16000;bits=16"
FRAME = RATE // 50 * 2  # 20 ms of mono, signed 16-bit PCM
SPEECH = b"".join(struct.pack("<h", round(5000 * math.sin(2 * math.pi * 220 * i / RATE)))
                  for i in range(3 * RATE // 10))
SILENCE = bytes(2 * RATE)
INBOUND = {"set_voice_mode", "voice_audio_chunk", "abort_request"}
OUTBOUND = {"set_voice_mode_response", "voice_input_state", "transcription_result"}
PRIVATE_OUTPUT = {"voice_input_state", "transcription_result", "assistant_chunk"}

TRANSCRIBER = r"""import io, json, os, struct, sys, time, wave
from pathlib import Path

root, phrase = Path(sys.argv[1]), sys.argv[2]
with wave.open(io.BytesIO(sys.stdin.buffer.read()), "rb") as wav:
    assert (wav.getnchannels(), wav.getsampwidth(), wav.getframerate(), wav.getcomptype()) == (1, 2, 16000, "NONE")
    samples = list(struct.iter_unpack("<h", wav.readframes(wav.getnframes())))
    assert samples and max(abs(x) for x, in samples) == 5000

hold = root / "hold"
with (root / "transcriber.jsonl").open("a", encoding="utf-8") as audit:
    print(json.dumps({"pid": os.getpid(), "held": hold.exists()}), file=audit)
deadline = time.monotonic() + 30
while hold.exists():
    assert time.monotonic() < deadline, "fixture did not stop the held worker"
    time.sleep(0.02)
print(phrase)
"""

SYNTHESIZER = r"""import sys, wave
sys.stdin.buffer.read()
with wave.open(sys.stdout.buffer, "wb") as wav:
    wav.setparams((1, 2, 8000, 800, "NONE", "not compressed"))
    wav.writeframes(b"\x01\x00" * 800)
"""


class LiveVoiceWire(Wire):
    capture_inbound = INBOUND
    capture_outbound = OUTBOUND | {"status"}

    def receive(self, kind, request_id=None, timeout=5, *, reject_unexpected=()):
        return super().receive(kind, request_id, timeout,
                               reject_unexpected=PRIVATE_OUTPUT | set(reject_unexpected))

    def chunk(self, pcm, *, last=False):
        self.send("voice_audio_chunk", audio=base64.b64encode(pcm).decode("ascii"),
                  format=FORMAT, isLast=last)

    def feed(self, pcm):
        for offset in range(0, len(pcm), FRAME):
            self.chunk(pcm[offset:offset + FRAME])

    def speaking(self, state):
        body = self.receive("voice_input_state")
        assert body["isSpeaking"] is state, body

    def finish_utterance(self, *, explicit=False):
        if explicit:
            self.feed(SPEECH[:-FRAME])
        else:
            self.feed(SPEECH)
        self.speaking(True)
        if explicit:
            self.chunk(SPEECH[-FRAME:], last=True)
        else:
            self.feed(SILENCE)
        self.speaking(False)

    def transcript(self, phrase):
        body = self.receive("transcription_result", timeout=15)
        assert body["text"] == phrase and "debugRecordingPath" not in body, body
        request = body["requestId"]
        assert isinstance(request, str) and request, body
        return request

    def assert_quiet(self):
        request = str(uuid4())
        self.send("ping", requestId=request)
        self.receive("pong", request)
        try:
            self.receive("pong", timeout=0.2)
        except TimeoutError:
            pass


def assert_unauthenticated(listen, client_id, agent):
    class NoCredentialWire(Wire):
        def _send_json(self, frame):
            assert frame.pop("auth")
            frame["capabilities"] = {"hello_rejection": True}
            super()._send_json(frame)
            super()._send_json({"type": "session", "message": {
                "type": "set_voice_mode", "agentId": agent, "enabled": True,
                "requestId": str(uuid4()),
            }})

    try:
        with NoCredentialWire(listen, "", client_id):
            raise AssertionError("Voice mode sender reached session setup without credentials")
    except AssertionError as error:
        rejection = error.args[0]
        assert isinstance(rejection, dict) and rejection["type"] == "hello.rejected", error
        assert rejection["reason"] == "password_required", rejection


def exercise(binary, root, codec=None, capture_path=None):
    home, workspace_path, other_path = (root / name for name in ("host", "workspace", "other"))
    for directory in (home, workspace_path, other_path):
        directory.mkdir(mode=0o700)
    env = {"HOME": str(root), "PATH": os.defpath, "LANG": "C.UTF-8", "TMPDIR": str(root),
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    phrase = f"live voice fixture {uuid4().hex}"
    transcriber, synthesizer = root / "transcriber", root / "synthesizer"
    write_executable(transcriber, TRANSCRIBER)
    write_executable(synthesizer, SYNTHESIZER)
    provider = ROOT / "crates/providers/tests/provider_fixture.py"
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "voiceInput": True,
        "dictation": {"executable": str(transcriber), "args": [str(root), phrase]},
        "voice": {"executable": str(synthesizer), "args": []},
        "providers": {
            "codex": {"command": sys.executable, "args": ["-B", str(provider), "codex"]},
            **{name: {"disabled": True}
               for name in ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }), encoding="utf-8")

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args],
                                cwd=root, env=env, capture_output=True, text=True, timeout=20)
        assert result.returncode == 0, (args, result.stderr)
        return json.loads(result.stdout)

    def rpc(method, **fields):
        return cli("rpc", method, json.dumps(fields))

    def create(workspace, title):
        return rpc("agent.create", workspaceId=workspace, provider="codex", title=title)["id"]

    def prompts(agent):
        return [row["data"]["text"] for row in rpc("agent.logs", id=agent)
                if row["kind"] == "user_message"]

    def settled(agent, count):
        return sum(row["kind"] == "completed" for row in rpc("agent.logs", id=agent)) == count

    capture = [] if codec is not None or capture_path is not None else None
    client_id = str(uuid4())
    hold = root / "hold"

    def cancel_held(owner, cancel, label, expected_invocations):
        hold.touch()
        try:
            owner.finish_utterance(explicit=True)
            rows = wait_until(lambda: audit_records(root)[expected_invocations - 1:],
                              f"{label}: held transcriber did not start")
            assert len(rows) == 1 and rows[0]["held"] is True, rows
            pid = rows[0]["pid"]
            assert live(pid), f"{label}: worker was not live before cancellation"
            cancel()
            wait_until(lambda: not live(pid), f"{label}: canceled transcriber was not reaped")
        finally:
            hold.unlink()

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        listen = endpoint["listen"]
        workspace = cli("--key", "live-voice-workspace", "workspace", "create", workspace_path)["id"]
        other_workspace = cli("--key", "live-voice-other", "workspace", "create", other_path)["id"]
        agent = create(workspace, "Live voice target")
        other_agent = create(other_workspace, "Unrelated agent")
        switched_agent = create(workspace, "Switch destination")
        token = (home / "runtime/local-credential").read_text(encoding="utf-8").strip()

        def connect():
            wire = LiveVoiceWire(listen, token, client_id, capture)
            try:
                capability = wire.server_info["capabilities"]["voice"]["voice"]
                assert capability["enabled"] is True, capability
                assert isinstance(capability["reason"], str), capability
            except BaseException:
                wire.close()
                raise
            return wire

        assert_unauthenticated(listen, client_id, agent)
        with connect() as owner, connect() as other:
            owner.mode(agent, True)
            other.mode(agent, True, accepted=False)
            other.feed(SPEECH)
            other.chunk(SPEECH[-FRAME:], last=True)
            other.assert_quiet()
            owner.assert_quiet()
            assert not audit_records(root), "A second socket used the owner's agent binding"

            owner.feed(SILENCE)
            owner.chunk(SILENCE[:FRAME], last=True)
            owner.assert_quiet()
            assert not audit_records(root), "Silence reached the transcriber"

            owner.finish_utterance()
            first = owner.transcript(phrase)
            owner.assert_quiet()
            other.assert_quiet()
            wait_until(lambda: settled(agent, 1), "Voice prompt did not complete in the selected agent")
            assert prompts(agent) == [phrase]
            assert not prompts(other_agent) and not prompts(switched_agent)

            cancel_held(owner, lambda: owner.send("abort_request"), "abort", 2)
            owner.assert_quiet()
            other.assert_quiet()
            assert prompts(agent) == [phrase], "Aborted transcription added a prompt"

            owner.finish_utterance(explicit=True)
            assert owner.transcript(phrase) != first, "Two utterances shared a transcription request ID"
            owner.assert_quiet()
            other.assert_quiet()
            wait_until(lambda: settled(agent, 2), "Explicit last chunk did not finish the voice prompt")
            assert prompts(agent) == [phrase, phrase]

            cancel_held(owner, lambda: owner.mode(switched_agent, True), "switch", 4)
            owner.assert_quiet()
            cancel_held(owner, lambda: owner.mode(switched_agent, False), "disable", 5)
            owner.assert_quiet()
            owner.feed(SPEECH)
            owner.chunk(SPEECH[-FRAME:], last=True)
            owner.assert_quiet()
            assert len(audit_records(root)) == 5, "Disabled mode started another transcription"

            owner.mode(agent, True)
            cancel_held(owner, owner.close, "disconnect", 6)
            other.assert_quiet()

        with connect() as reconnected:
            reconnected.feed(SPEECH)
            reconnected.chunk(SPEECH[-FRAME:], last=True)
            reconnected.assert_quiet()
            reconnected.mode(agent, True)

        assert prompts(agent) == [phrase, phrase], "Cancellation or replay added an extra user prompt"
        assert not prompts(other_agent), "The unrelated agent received a voice prompt"
        assert not prompts(switched_agent), "Switching or disabling mode added a user prompt"

    assert [row["held"] for row in audit_records(root)] == [False, True, False, True, True, True], (
        "Unexpected transcriber invocations"
    )
    if capture_path is not None:
        with capture_path.open("x", encoding="utf-8") as output:
            json.dump(capture, output)
    if codec is not None:
        validator = ROOT / "apps/workspace/scripts/test-support/live-voice-frames.mjs"
        subprocess.run(["node", validator, codec], input=json.dumps(capture),
                       text=True, check=True, timeout=30)
    print("Live voice: authentication, socket ownership, silence and explicit segmentation, "
          "agent delivery and cancellation passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--voice-codec", type=Path, metavar="MESSAGES_JS",
                        help="validate captured frames using Node and the built protocol dist/messages.js")
    parser.add_argument("--capture", type=Path, help="save synthetic wire frames for pinned codec validation")
    args = parser.parse_args()
    if args.voice_codec is not None and not args.voice_codec.is_file():
        parser.error("--voice-codec must point to the built protocol dist/messages.js")
    with tempfile.TemporaryDirectory(prefix="pilsner-live-voice-") as temp:
        exercise(args.binary.resolve(), Path(temp).resolve(), args.voice_codec, args.capture)
