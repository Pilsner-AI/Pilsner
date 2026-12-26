#!/usr/bin/env python3
"""Exercise voice onboarding and HTTP hostname policy on disposable local homes."""
import http.client
import json
import os
from pathlib import Path
import pty
import select
import socket
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_voice_journey import Wire


def exercise(binary, root):
    env = {"HOME": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TMPDIR": str(root), "TOKIO_WORKER_THREADS": "2"}
    home = root / "host"
    config = home / "config.json"
    endpoint = home / "runtime/endpoint.json"

    def cli(*args, code=None):
        reply = subprocess.run([binary, "--home", home, "--json", *args], cwd=root, env=env,
                               stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=45)
        if code:
            assert reply.returncode == 1 and not reply.stdout, reply
            assert json.loads(reply.stderr)["error"]["code"] == code, reply
            return None
        assert reply.returncode == 0 and not reply.stderr, reply
        return json.loads(reply.stdout)

    def stop():
        if endpoint.exists():
            cli("daemon", "stop")

    def capabilities():
        listen = json.loads(endpoint.read_text())["listen"]
        token = (home / "runtime/local-credential").read_text()
        with Wire(listen, token, str(uuid4())) as wire:
            return wire.server_info["features"], wire.server_info["capabilities"]["voice"]

    def health(listen, authority, target="/healthz"):
        host, port = listen.rsplit(":", 1)
        with socket.create_connection((host, int(port)), timeout=5) as sock:
            sock.sendall((f"GET {target} HTTP/1.1\r\n{authority}\r\nConnection: close\r\n\r\n").encode())
            response = http.client.HTTPResponse(sock)
            response.begin()
            return response.status

    cli("onboard", "--hostnames", "https://pilsner.invalid", code="ONBOARD_INVALID_HOSTNAMES")
    cli("onboard", "--allowed-hosts", "foo.test,,bar.test", code="ONBOARD_INVALID_HOSTNAMES")
    assert not home.exists()
    cli("onboard", "--voice", "enable", code="ONBOARD_VOICE_COMMANDS_REQUIRED")
    assert not config.exists() and not endpoint.exists()
    cli("onboard", "--voice", "ask")
    try:
        features, caps = capabilities()
        assert not caps["dictation"]["enabled"] and not caps["voice"]["enabled"]
        assert not features["pilsnerVoiceOutput"]
        assert "speechEnabled" not in json.loads(config.read_text())
    finally:
        stop()

    speech = root / "local-speech"
    speech.write_text("#!/bin/sh\nexit 91\n")
    speech.chmod(0o700)
    document = {"listen": "127.0.0.1:0", "voice": {"executable": str(speech)},
                "dictation": {"executable": str(speech)}, "trustedWorkspaces": []}
    config.write_text(json.dumps(document))
    try:
        enabled = cli("onboard", "--voice", "enable", "--hostnames", " Local-Test, .Example.TEST. ")
        assert enabled["action"] == "started" and enabled["listen"].startswith("127.0.0.1:")
        expected = {**document, "voiceInput": True, "speechEnabled": True,
                    "hostnames": ["local-test", ".example.test"]}
        assert json.loads(config.read_text()) == expected
        features, caps = capabilities()
        assert caps["dictation"]["enabled"] and caps["voice"]["enabled"]
        assert features["pilsnerVoiceOutput"]

        listen = enabled["listen"]
        for authority in (listen, "localhost", "a.localhost", "[::1]:8787", "LOCAL-TEST",
                          "exAmple.Test.", "sub.example.test:443"):
            assert health(listen, f"Host: {authority}") == 200, authority
        for authority in ("unlisted.test", "notexample.test", "example.test.unlisted.test"):
            assert health(listen, f"Host: {authority}") == 403, authority
        assert health(listen, "Host: local-test\r\nHost: example.test") == 400
        assert health(listen, "Host: local-test", "http://example.test/healthz") == 400
        assert health(listen, "Host: invalid host") == 400
        assert health(listen, "Host: unlisted.test", "/ws") == 403

        previous = config.read_bytes()
        again = cli("onboard", "--voice", "ask")
        assert again["action"] == "already_running" and again["pid"] == enabled["pid"]
        assert config.read_bytes() == previous
        disabled = cli("onboard", "--voice", "disable", "--allowed-hosts", "another.test")
        assert disabled["pid"] == enabled["pid"]
        assert json.loads(config.read_text()) == {
            **expected, "speechEnabled": False, "hostnames": ["another.test"],
        }
        features, caps = capabilities()
        assert not caps["dictation"]["enabled"] and not caps["voice"]["enabled"]
        assert not features["pilsnerVoiceOutput"]
        assert health(listen, "Host: local-test") == 403
        assert health(listen, "Host: another.test") == 200
        assert cli("onboard", "--voice", "enable", "--hostnames", "true")["pid"] == enabled["pid"]
        assert health(listen, "Host: any-valid.test") == 200
        assert health(listen, "Host: invalid host") == 400
        assert capabilities()[1]["voice"]["enabled"]
    finally:
        stop()

    config.write_text(json.dumps(document))
    master, slave = pty.openpty()
    try:
        process = subprocess.Popen([binary, "--home", home, "onboard", "--voice", "ask"],
                                   cwd=root, env=env, stdin=slave, stdout=slave, stderr=slave)
        output = b""
        while b"[y/N]" not in output:
            assert select.select([master], [], [], 10)[0], output
            output += os.read(master, 4096)
        os.write(master, b"yes\n")
        assert process.wait(timeout=30) == 0
        assert json.loads(config.read_text())["voiceInput"] is True
    finally:
        os.close(master)
        os.close(slave)
        if process.poll() is None:
            process.kill()
            process.wait(timeout=5)
        stop()
    print("PASS: voice setup, terminal ask, live disable/re-enable, and defensive HTTP hostname policy")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-onboard-voice-hostnames-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
