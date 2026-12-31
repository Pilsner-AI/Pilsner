#!/usr/bin/env python3
"""Exercise daemon password changes through a local PTY and loopback sockets."""

import base64
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import socket
import select
import subprocess
import sys
import tempfile
import termios
import time
from uuid import uuid4

from hub_init_journey import terminal
from hub_login_journey import check_no_secrets
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


PROMPTS = (b"New daemon password: ", b"Confirm daemon password: ")


class PasswordWire(Wire):
    """Use the shared WebSocket frame helpers with a browser-style upgrade."""

    def __init__(self, listen, password, *, protocol=False, accepted=True, hello_password=None, owned=False):
        host, port = listen.split(":")
        assert host == "127.0.0.1"
        self.sock = socket.create_connection((host, int(port)), timeout=5)
        self.buffer = bytearray()
        self.capture = None
        try:
            key = base64.b64encode(os.urandom(16)).decode("ascii")
            offer = f"paseo.bearer.{password}" if protocol else None
            self.sock.sendall((
                f"GET /ws HTTP/1.1\r\nHost: {listen}\r\n"
                "Upgrade: websocket\r\nConnection: Upgrade\r\n"
                f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n"
                + (f"Sec-WebSocket-Protocol: {offer}\r\n" if offer else "") + "\r\n"
            ).encode("ascii"))
            deadline = time.monotonic() + 15
            while b"\r\n\r\n" not in self.buffer:
                assert len(self.buffer) < 8192, "Oversized upgrade response"
                self._fill(deadline)
            header, _, rest = bytes(self.buffer).partition(b"\r\n\r\n")
            self.buffer = bytearray(rest)
            assert header.startswith(b"HTTP/1.1 101 "), "Unexpected WebSocket upgrade status"
            headers = {name.lower(): value.strip()
                       for name, value in (line.split(b":", 1) for line in header.split(b"\r\n")[1:])}
            expect = base64.b64encode(hashlib.sha1(
                (key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode("ascii")
            ).digest())
            assert headers[b"sec-websocket-accept"] == expect, "Invalid WebSocket accept header"
            assert headers.get(b"sec-websocket-protocol") == (
                offer.encode("ascii") if offer and accepted else None
            ), "Unexpected WebSocket subprotocol negotiation"
            self._send_json({
                "type": "hello", "protocolVersion": 1, "clientId": str(uuid4()),
                "clientType": "browser", "capabilities": {"hello_rejection": True,
                    **({"owned_subscriptions": True} if owned else {})},
                "auth": {"kind": "password", "password": hello_password or password},
            })
            result = self._read(time.monotonic() + 15)
            if accepted:
                assert result.get("type") == "session", "Password hello was not admitted"
                message = result["message"]
                assert message.get("type") == "status", "Expected server status after hello"
                assert message["payload"].get("status") == "server_info", "Expected server information"
                assert "workflowAttention" not in message["payload"]
            else:
                assert result.get("type") == "hello.rejected", "Wrong password was admitted"
                assert result.get("reason") == "incorrect_password", "Unexpected rejection reason"
        except BaseException:
            self.close()
            raise

    def expect_closed(self):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            try:
                self._read(deadline)
            except (ConnectionResetError, BrokenPipeError):
                return
            except AssertionError as error:
                # The shared frame reader signals either an EOF or an explicit close.
                message = str(error)
                if "closed" not in message:
                    raise AssertionError("Expected old password socket to disconnect") from None
                return
        raise AssertionError("Old password socket did not disconnect")


def ping(wire):
    request = str(uuid4())
    wire.send("ping", requestId=request)
    wire.receive("pong", request, timeout=10)


def exercise(binary, root):
    home = root / "home"
    home.mkdir(mode=0o700)
    env = {
        "HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root),
        "LANG": "C.UTF-8", "TOKIO_WORKER_THREADS": "2",
    }
    original = {
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }

    def configure(path, value):
        target = path / "config.json"
        target.touch(mode=0o600)
        target.write_text(json.dumps(value), encoding="utf-8")

    configure(home, original)
    config = home / "config.json"
    first = "fixture-first-" + uuid4().hex
    second = "fixture rotated \u00e9 " + uuid4().hex
    wrong = "fixture-wrong-" + uuid4().hex
    short = "\u00e9" * 5
    oversize = "\u00e9" * 129
    minimum = "\u00e9" * 6
    maximum = "\u00e9" * 128
    values = [first, second, wrong, short, oversize, minimum, maximum]
    base = [binary, "--home", home, "--json"]
    command = ["daemon", "set-password"]

    def cli(*args, expected=True, extra=None, argv=None):
        child = subprocess.run([*(base if argv is None else argv), *args], cwd=root,
                               env=env | (extra or {}), stdin=subprocess.DEVNULL,
                               capture_output=True, timeout=40)
        check_no_secrets(child.stdout + child.stderr, values)
        assert (child.returncode == 0) is expected, "Unexpected daemon CLI outcome"
        if expected:
            assert not child.stderr, "Unexpected daemon CLI stderr"
            return json.loads(child.stdout)
        assert not child.stdout, "Failure emitted a success record"
        assert child.stderr, "Failure lacked an error diagnostic"

    def set_password(new, confirmation, live, *, ok=True, early=False):
        status, output = terminal(
            [*base, *command], root, env, values, time.monotonic() + 35,
            [(prompt, value.encode("utf-8")) for prompt, value in zip(PROMPTS, [new, confirmation])],
            allow_early_exit=early,
        )
        assert (status == 0) is ok, "Unexpected interactive password edit outcome"
        if ok:
            data = next((line for line in output.splitlines() if line.lstrip().startswith(b"{")), None)
            if data is None:
                # Hidden PTY input may leave the JSON receipt on the prompt line.
                start = output.find(b"{")
                assert start >= 0, "Missing interactive password receipt"
                data = output[start:].strip()
            record = json.loads(data)
            assert record["action"] == "password_set" and record["passwordConfigured"] is True
            assert record["appliedLive"] is live, "Unexpected live set result"
        else:
            assert b'"action":"password_set"' not in output, "Failed edit claimed to save a password"

    def verifier():
        content = config.read_bytes()
        check_no_secrets(content, values)
        data = json.loads(content)
        assert "password" not in data and "passwordFile" not in data
        value = data["passwordVerifier"]
        assert isinstance(value, str) and len(value) > 32, "Missing persisted password verifier"
        assert config.stat().st_mode & 0o077 == 0, "Password verifier file is not private"
        result = cli("daemon", "config", "get")
        assert value not in json.dumps(result), "Configuration output exposed the verifier"
        rendered = json.dumps(result.get("value", result))
        assert "[redacted]" in rendered or "passwordVerifier" not in rendered
        direct = cli("daemon", "config", "get", "passwordVerifier")
        assert direct.get("value") == "[redacted]", "Direct config lookup did not redact the verifier"
        return value

    # Owner and invocation restrictions must fail before reading from a terminal.
    initial = config.read_bytes()
    missing = root / "missing-home"
    cli(*command, "--remove", expected=False, argv=[binary, "--home", missing, "--json"])
    assert not missing.exists(), "Password command initialized a missing home"
    cli("--host", "ws://127.0.0.1:1/ws", *command, "--remove", expected=False)
    for key in ["PILSNER_AGENT_ID", "PILSNER_WORKSPACE_ID"]:
        cli(*command, "--remove", expected=False, extra={key: "fixture-binding"})
    assert config.read_bytes() == initial
    foreign = root / "password-file-home"
    foreign.mkdir(mode=0o700)
    password_file = foreign / "external-password"
    password_file.touch(mode=0o600)
    password_file.write_text(wrong)
    foreign_config = {**original, "passwordFile": str(password_file)}
    configure(foreign, foreign_config)
    cli(*command, "--remove", expected=False, argv=[binary, "--home", foreign, "--json"])
    assert json.loads((foreign / "config.json").read_bytes()) == foreign_config
    assert password_file.read_text() == wrong

    # Replacing the contents of an external file does not change its path.
    with FixtureHost(binary, foreign, env) as external:
        listen = external.start()["listen"]
        local = (foreign / "runtime/local-credential").read_text().strip()
        values.append(local)
        with Wire(listen, local, str(uuid4())) as owner, PasswordWire(listen, wrong) as visitor:
            reload_external = [binary, "--home", foreign, "--json"]
            cli("daemon", "reload", argv=reload_external)
            ping(visitor)
            password_file.write_text(first + "\n")
            cli("daemon", "reload", argv=reload_external)
            visitor.expect_closed()
            ping(owner)
            with PasswordWire(listen, wrong, accepted=False):
                pass
            with PasswordWire(listen, first, protocol=True) as current:
                ping(current)
    check_no_secrets(external.log.read_bytes(), values)

    # A Ctrl-C byte in a hidden prompt must leave the caller's terminal usable.
    master, slave = os.openpty()
    try:
        before = termios.tcgetattr(slave)
        with subprocess.Popen([*base, *command], cwd=root, env=env, stdin=slave,
                              stdout=slave, stderr=slave) as child:
            try:
                output = bytearray()
                while PROMPTS[0] not in output:
                    assert select.select([master], [], [], 10)[0], "Missing password prompt"
                    output.extend(os.read(master, 4096))
                    assert len(output) < 8192
                assert not termios.tcgetattr(slave)[3] & termios.ECHO
                os.write(master, b"\x03")
                assert child.wait(timeout=10) != 0
                assert termios.tcgetattr(slave) == before, "Terminal modes changed on cancellation"
            finally:
                if child.poll() is None:
                    child.kill()
    finally:
        os.close(master)
        os.close(slave)
    assert config.read_bytes() == initial

    for rejected in (short, oversize):
        set_password(rejected, rejected, False, ok=False, early=True)
        assert config.read_bytes() == initial
    set_password(first, wrong, False, ok=False)
    assert config.read_bytes() == initial
    set_password(minimum, minimum, False)
    alternate = verifier()
    set_password(maximum, maximum, False)
    verifier()
    # The first operator must not overwrite a second operator's edit while typing.
    def replace_during_prompt():
        configure(home, {**original, "passwordVerifier": alternate})
        return first.encode()

    status, output = terminal(
        [*base, *command], root, env, values, time.monotonic() + 35,
        [(PROMPTS[0], first.encode()), (PROMPTS[1], replace_during_prompt)],
    )
    assert status != 0 and b"PASSWORD_CHANGED" in output
    assert verifier() == alternate
    set_password(first, first, False)
    saved = verifier()
    cli("daemon", "config", "unset", "passwordVerifier", expected=False)
    cli("daemon", "config", "set", "passwordVerifier", "invalid", expected=False)
    assert verifier() == saved
    saved_config = json.loads(config.read_bytes())
    # The standalone host accepts an explicit launch secret, never the client's
    # outbound password or a password inherited from a Paseo installation.
    override = "fixture-launch-" + uuid4().hex
    values.append(override)
    deployment = {"PILSNER_DAEMON_PASSWORD": override, "PILSNER_PASSWORD": wrong,
                  "PASEO_PASSWORD": second}

    def assert_launch(endpoint, expected):
        address = endpoint["listen"]
        token = (home / "runtime/local-credential").read_text().strip()
        values.append(token)
        with Wire(address, token, str(uuid4())) as owner, PasswordWire(address, expected) as visitor:
            request = str(uuid4())
            visitor.send("workspace.workflow.attention.request", requestId=request)
            denied = visitor.receive("error", request)
            assert "Workflow reviews unavailable" in denied["error"] and "items" not in denied
            assert owner.server_info["passwordManagedByEnv"] is True
            assert owner.server_info["passwordConfigured"] is True
            assert owner.server_info["features"]["daemonPasswordManagement"] is False
            req = str(uuid4())
            owner.send("daemon.get_status.request", requestId=req, includeProviders=False)
            status = owner.receive("daemon.get_status.response", req)
            assert status["passwordManagedByEnv"] and status["passwordConfigured"]
            check_no_secrets(json.dumps(status).encode(), values)
            req = str(uuid4())
            owner.send("daemon.auth.password.set.request", requestId=req, password=None)
            assert owner.receive("rpc_error", req)["code"] == "managed_by_env"
            cli(*command, "--remove", expected=False)
            assert json.loads(config.read_bytes()) == saved_config
            for rejected in (first, wrong, second):
                with PasswordWire(address, rejected, accepted=False):
                    pass
            configure(home, original)
            report = cli("daemon", "reload", argv=[binary, "--home", home, "--format", "json"])
            assert report["overrideControlledPaths"] == ["passwordVerifier"], report
            assert "passwordVerifier" not in report["appliedPaths"]
            ping(visitor)
            configure(home, saved_config)
            cli("daemon", "reload")
            ping(owner)
            ping(visitor)
            cli("--host", f"ws://{address}/ws", "daemon", "status",
                extra={"PILSNER_PASSWORD": expected})
            cli("--host", f"ws://{address}/ws", "daemon", "status",
                extra={"PILSNER_DAEMON_PASSWORD": expected}, expected=False)

    with FixtureHost(binary, home, env | deployment) as foreground:
        assert_launch(foreground.start(), override)
    check_no_secrets(foreground.log.read_bytes(), values)
    for rejected in ("", short, oversize, first + " ", "bad\n" + first):
        cli("daemon", "start", extra={"PILSNER_DAEMON_PASSWORD": rejected}, expected=False)
        assert not (home / "runtime/endpoint.json").exists()
    try:
        cli("daemon", "start", extra=deployment)
        endpoint_path = home / "runtime/endpoint.json"
        started = json.loads(endpoint_path.read_bytes())
        assert_launch(started, override)
        cli("daemon", "restart", expected=False)
        cli("daemon", "restart", extra={"PILSNER_DAEMON_PASSWORD": short}, expected=False)
        assert json.loads(endpoint_path.read_bytes()) == started
        cli("daemon", "restart", "--kill-terminals", extra=deployment, expected=False)
        cli("daemon", "restart", "--kill-terminals")
        supervised = json.loads(endpoint_path.read_bytes())
        assert supervised["pid"] != started["pid"] and supervised["listen"] == started["listen"]
        with PasswordWire(supervised["listen"], override) as visitor:
            ping(visitor)
        rotated = "fixture-restarted-" + uuid4().hex
        values.append(rotated)
        cli("daemon", "restart", extra={"PILSNER_DAEMON_PASSWORD": rotated})
        restarted = json.loads(endpoint_path.read_bytes())
        assert restarted["pid"] != supervised["pid"]
        assert_launch(restarted, rotated)
        with PasswordWire(restarted["listen"], override, accepted=False):
            pass
    finally:
        cli("daemon", "stop")
    assert verifier() == saved
    configure(home, {**original, "allowRemote": True})
    cli("daemon", "start", extra={"PILSNER_PASSWORD": wrong, "PASEO_PASSWORD": first}, expected=False)
    with FixtureHost(binary, home, env | deployment) as remote:
        with PasswordWire(remote.start()["listen"], override) as visitor:
            ping(visitor)
    assert "passwordVerifier" not in json.loads(config.read_bytes())
    check_no_secrets(remote.log.read_bytes(), values)
    print("PASS: launch-only verifier, explicit client target, independent rotation and owner continuity")
    configure(home, {**saved_config, "allowRemote": True})
    cli(*command, "--remove", expected=False)
    assert verifier() == saved
    configure(home, saved_config)
    assert not (home / "runtime" / "endpoint.json").exists()

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        token = (home / "runtime/local-credential").read_text().strip()
        values.append(token)
        with ExitStack() as connections:
            owner = connections.enter_context(Wire(endpoint["listen"], token, str(uuid4())))
            first_plain = connections.enter_context(PasswordWire(endpoint["listen"], first))
            first_browser = connections.enter_context(PasswordWire(endpoint["listen"], first, protocol=True))
            for connection in (owner, first_plain, first_browser):
                ping(connection)
            for changed in ({"passwordVerifier": "malformed"}, {"passwordFile": str(password_file)}):
                configure(home, {**saved_config, **changed})
                cli("daemon", "reload", expected=False)
                ping(first_plain)
                ping(owner)
            configure(home, saved_config)
            cli("daemon", "reload")
            ping(first_browser)
            with PasswordWire(endpoint["listen"], wrong, protocol=True, accepted=False):
                pass
            # A failed bearer cannot be retried with a different password on the same socket.
            with PasswordWire(endpoint["listen"], wrong, protocol=True, accepted=False, hello_password=first):
                pass
            set_password(second, wrong, True, ok=False)
            assert verifier() == saved
            ping(first_plain)
            set_password(second, second, True)
            assert verifier() != saved
            first_plain.expect_closed()
            first_browser.expect_closed()
            ping(owner)
            with PasswordWire(endpoint["listen"], first, accepted=False):
                pass
            with PasswordWire(endpoint["listen"], second) as live:
                ping(live)
            cli("--host", f'ws://{endpoint["listen"]}/ws', "daemon", "status",
                extra={"PILSNER_PASSWORD": second})
        persisted = verifier()

        endpoint = daemon.restart()
        token = (home / "runtime/local-credential").read_text().strip()
        values.append(token)
        assert verifier() == persisted
        with Wire(endpoint["listen"], token, str(uuid4())) as owner, \
                PasswordWire(endpoint["listen"], second) as rotated:
            with PasswordWire(endpoint["listen"], first, accepted=False):
                pass
            ping(rotated)
            removed = cli(*command, "--remove")
            assert removed["action"] == "password_removed" and removed["passwordConfigured"] is False
            assert removed["appliedLive"] is True
            assert "passwordVerifier" not in json.loads(config.read_bytes())
            rotated.expect_closed()
            ping(owner)
            with PasswordWire(endpoint["listen"], second, accepted=False):
                pass
            set_password(first, first, True)
            verifier()
            with PasswordWire(endpoint["listen"], first, protocol=True) as restored:
                ping(restored)
            ping(owner)
    check_no_secrets(daemon.log.read_bytes(), values)
    print("PASS: daemon password PTY privacy, offline and live edits, verifier redaction, rotation, restart and owner continuity")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-daemon-password-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
