#!/usr/bin/env python3
"""Exercise socket-owned dictation with synthetic PCM and a local command."""

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import time
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire, write_executable


PREFIX = "dictation_stream_"
RATE = 22050
FORMAT = f"audio/pcm;rate={RATE};bits=16"
INVALID_AUDIO = "!invalid-base64-dictation-fixture!"
MARKER = "fixture-transcript:"
INBOUND = {PREFIX + kind for kind in ("start", "chunk", "finish", "cancel")}
OUTBOUND = {PREFIX + kind for kind in ("ack", "finish_accepted", "partial", "final", "error")}

# The worker records only WAV metadata, the PCM digest, and argv. A hold file
# lets the journey prove cancellation happened while the child was still live.
TRANSCRIBER = r"""import hashlib, io, json, os, sys, time, wave
from pathlib import Path

root = Path(sys.argv[1])
with wave.open(io.BytesIO(sys.stdin.buffer.read()), "rb") as wav:
    pcm = wav.readframes(wav.getnframes())
    digest = hashlib.sha256(pcm).hexdigest()
    record = {"pid": os.getpid(), "args": sys.argv[1:], "digest": digest,
              "wav": [wav.getnchannels(), wav.getsampwidth(), wav.getframerate(),
                      wav.getnframes(), wav.getcomptype()]}
with (root / "transcriber.jsonl").open("a", encoding="utf-8") as audit:
    audit.write(json.dumps(record) + "\n")

deadline = time.monotonic() + 15
hold = root / f"{digest}.hold"
while hold.exists():
    if time.monotonic() >= deadline:
        sys.exit(1)
    time.sleep(0.02)

sys.stdout.buffer.write(f"fixture-transcript:{digest} \u00e9\n".encode("utf-8"))
"""


class DictationWire(Wire):
    capture_inbound = INBOUND
    capture_outbound = OUTBOUND | {"status"}

    def reply(self, kind, stream, timeout=5):
        body = self.receive(PREFIX + kind, timeout=timeout, reject_unexpected=OUTBOUND)
        assert body.get("dictationId") == stream, f"{kind} reply used an unrelated dictation ID"
        assert "debugRecordingPath" not in body, "Fixture unexpectedly enabled audio recording"
        return body

    def start(self, stream):
        self.send(PREFIX + "start", dictationId=stream, format=FORMAT)
        assert self.reply("ack", stream).get("ackSeq") == -1, "Start did not reset the ACK"

    def chunk(self, stream, seq, pcm, *, ack=None, format=FORMAT):
        audio = pcm if isinstance(pcm, str) else encoded(pcm)
        self.send(PREFIX + "chunk", dictationId=stream, seq=seq, audio=audio, format=format)
        if ack is not None:
            assert self.reply("ack", stream).get("ackSeq") == ack, "Incorrect contiguous ACK"

    def finish(self, stream, final_seq, *, accepted=True):
        self.send(PREFIX + "finish", dictationId=stream, finalSeq=final_seq)
        if accepted:
            timeout = self.reply("finish_accepted", stream).get("timeoutMs")
            assert type(timeout) is int and timeout > 0, "Missing positive finalization deadline"

    def cancel(self, stream):
        self.send(PREFIX + "cancel", dictationId=stream)

    def assert_final(self, stream, pcm=None):
        text = "" if pcm is None else f"{MARKER}{digest(pcm)} \u00e9"
        assert self.reply("final", stream, timeout=10).get("text") == text, "Unexpected final text"

    def assert_error(self, stream, *, retryable=None):
        body = self.reply("error", stream)
        assert isinstance(body.get("error"), str) and body["error"], "Missing dictation error"
        assert type(body.get("retryable")) is bool, "Missing retry policy"
        if retryable is not None:
            assert body["retryable"] is retryable, "Unexpected retry policy"
        assert INVALID_AUDIO not in body["error"], "Error exposed the invalid audio payload"

    def assert_quiet(self):
        # Establish that preceding requests were processed, then check for late replies.
        request = str(uuid4())
        self.send("ping", requestId=request)
        self.receive("pong", request, reject_unexpected=OUTBOUND)
        try:
            self.receive("pong", timeout=0.2, reject_unexpected=OUTBOUND)
        except TimeoutError:
            pass


def encoded(pcm):
    return base64.b64encode(pcm).decode("ascii")


def digest(pcm):
    return hashlib.sha256(pcm).hexdigest()


def make_pcm():
    return b"".join(struct.pack("<h", (1200 + byte) * (-1 if i % 2 else 1))
                    for i, byte in enumerate(uuid4().bytes * 40))


def audit_records(root):
    audit = root / "transcriber.jsonl"
    if not audit.exists():
        return []
    return [json.loads(line) for line in audit.read_text(encoding="utf-8").splitlines()]


def wait_until(check, why):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        if result := check():
            return result
        time.sleep(0.02)
    raise AssertionError(why)


def live(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


def validate_frames(capture, codec):
    validator = (Path(__file__).resolve().parents[1]
                 / "apps/workspace/scripts/test-support/dictation-frames.mjs")
    subprocess.run(["node", validator, codec], input=json.dumps(capture),
                   text=True, check=True, timeout=30)


def exercise(binary, root, codec=None):
    home = root / "host"
    home.mkdir(mode=0o700)
    config = home / "config.json"
    env = {key: val for key, val in os.environ.items() if key in {"PATH", "LANG", "TMPDIR"}}
    env.update(HOME=str(root), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
    settings = {
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True}
                      for name in ("codex", "claude", "copilot", "opencode", "pi", "omp")},
    }
    executable = root / "transcriber"
    write_executable(executable, TRANSCRIBER)
    config.write_text(json.dumps(settings), encoding="utf-8")
    capture = [] if codec is not None else None
    client_id = str(uuid4())

    def connect(endpoint, enabled=True):
        token = (home / "runtime/local-credential").read_text(encoding="utf-8").strip()
        wire = DictationWire(endpoint["listen"], token, client_id, capture)
        try:
            capability = wire.server_info["capabilities"]["voice"]["dictation"]
            assert capability["enabled"] is enabled, "Incorrect dictation capability"
            assert isinstance(capability["reason"], str), "Missing dictation capability reason"
        except BaseException:
            wire.close()
            raise
        return wire

    first, middle, last, foreign, blocked, fresh, replay = (make_pcm() for _ in range(7))
    quiet = struct.pack("<hh", -299, 299) * 320
    with FixtureHost(binary, home, env) as daemon:
        with connect(daemon.start(), enabled=False) as disabled:
            disabled.send(PREFIX + "start", dictationId="disabled", format=FORMAT)
            disabled.assert_error("disabled", retryable=False)
        settings["dictation"] = {"executable": str(executable), "args": [str(root)]}
        config.write_text(json.dumps(settings), encoding="utf-8")
        endpoint = daemon.restart()

        with connect(endpoint) as owner, connect(endpoint) as other:
            stream = "ordered"
            owner.start(stream)
            owner.chunk(stream, 2, last, ack=-1)
            owner.chunk(stream, 2, last, ack=-1)
            owner.chunk(stream, 0, first, ack=0)
            owner.chunk(stream, 0, first, ack=0)
            other.chunk(stream, 1, foreign)
            other.assert_error(stream, retryable=True)
            owner.finish(stream, 2)
            owner.assert_quiet()
            assert not audit_records(root), "The transcriber ran before the missing chunk arrived"

            # Identical client and dictation IDs still describe two independent recordings.
            other.start(stream)
            other.chunk(stream, 0, foreign, ack=0)
            other.finish(stream, 0)
            other.assert_final(stream, foreign)
            owner.chunk(stream, 1, middle, ack=2)
            owner.assert_final(stream, first + middle + last)
            other.assert_quiet()

            owner.start("empty")
            owner.finish("empty", 0, accepted=False)
            owner.assert_error("empty", retryable=True)

            owner.start("format")
            owner.chunk("format", 0, first, format="audio/pcm;rate=16000;bits=16")
            owner.assert_error("format")
            owner.start("base64")
            owner.chunk("base64", 0, INVALID_AUDIO)
            owner.assert_error("base64")

            owner.start("silent")
            owner.chunk("silent", 0, quiet, ack=0)
            owner.finish("silent", 0)
            owner.assert_final("silent")
            assert len(audit_records(root)) == 2, "Invalid or quiet input reached the transcriber"

            stream = "canceled"
            blocked_digest = digest(blocked)
            hold = root / f"{blocked_digest}.hold"
            hold.touch()
            owner.start(stream)
            owner.chunk(stream, 0, blocked, ack=0)
            owner.finish(stream, 0)

            def blocked_pid():
                return next((row["pid"] for row in audit_records(root)
                             if row["digest"] == blocked_digest), None)

            pid = wait_until(blocked_pid, "The held transcriber did not start")
            assert live(pid), "The transcriber exited before cancellation"
            # A transport retry while the command is still running must not
            # cancel the accepted recording or start a second transcription.
            owner.chunk(stream, 0, blocked, ack=0)
            owner.finish(stream, 0)
            assert live(pid) and len(audit_records(root)) == 3
            owner.cancel(stream)
            owner.assert_quiet()
            wait_until(lambda: not live(pid), "Cancellation left the transcriber running")
            hold.unlink()

            owner.start(stream)
            owner.chunk(stream, 0, fresh, ack=0)
            owner.finish(stream, 0)
            owner.assert_final(stream, fresh)
            owner.assert_quiet()

            owner.start("replay")
            owner.chunk("replay", 0, replay, ack=0)

        with connect(endpoint) as reconnected:
            reconnected.finish("replay", 0, accepted=False)
            reconnected.assert_error("replay", retryable=True)
            reconnected.start("replay")
            reconnected.chunk("replay", 0, replay, ack=0)
            reconnected.finish("replay", 0)
            reconnected.assert_final("replay", replay)
            reconnected.assert_quiet()

    expected = [foreign, first + middle + last, blocked, fresh, replay]
    records = audit_records(root)
    assert len(records) == len(expected), "Incorrect number of transcriber invocations"
    for record, pcm in zip(records, expected):
        assert record["wav"] == [1, 2, RATE, len(pcm) // 2, "NONE"], "Unexpected stdin WAV"
        assert record["digest"] == digest(pcm), "PCM order or contents changed"
        assert record["args"] == [str(root)], "Transcriber argv contained unexpected data"
    host_log = daemon.log.read_bytes()
    assert MARKER.encode() not in host_log, "Transcript leaked into daemon output"
    assert INVALID_AUDIO.encode() not in host_log, "Rejected audio leaked into daemon output"
    for pcm in (first, middle, last, foreign, blocked, fresh, replay, quiet, *expected):
        assert pcm[:32] not in host_log and encoded(pcm)[:40].encode() not in host_log, (
            "Dictation audio leaked into daemon output"
        )
    if capture is not None:
        validate_frames(capture, codec)
    print("Dictation: capability, ordered WAV, socket isolation, validation, cancellation, "
          "replay and privacy passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--voice-codec", type=Path, metavar="MESSAGES_JS",
                        help="validate captured frames using Node and the built protocol dist/messages.js")
    args = parser.parse_args()
    if args.voice_codec is not None and not args.voice_codec.is_file():
        parser.error("--voice-codec must point to the built protocol dist/messages.js")
    with tempfile.TemporaryDirectory(prefix="pilsner-dictation-") as temp:
        exercise(args.binary.resolve(), Path(temp).resolve(), args.voice_codec)
