#!/usr/bin/env python3
"""Verify owner-paired route isolation and bounded cleanup on disposable loopback hosts."""

from contextlib import ExitStack, closing, contextmanager
import json
import os
from pathlib import Path
import selectors
import signal
import sqlite3
import subprocess
import sys
import tempfile
from uuid import uuid4
import zlib

from daemon_password_journey import PasswordWire
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


OPEN = "hosts.route.open.request"
OPENED = "hosts.route.open.response"
SEND = "hosts.route.frame.request"
FRAME = "hosts.route.frame"
CLOSE = "hosts.route.close.request"
CLOSED = "hosts.route.closed"
ROUTE_REPLIES = (OPENED, FRAME, CLOSED, "rpc_error")
UNKNOWN = "sub_fixture_unknown"


def ping(wire, *, quiet=False):
    rid = uuid4().hex
    wire.send("ping", requestId=rid)
    wire.receive("pong", rid, timeout=5, reject_unexpected=ROUTE_REPLIES if quiet else ())


def opening(wire, server, scope):
    rid = uuid4().hex
    wire.send(OPEN, requestId=rid, serverId=server, scopeId=scope)
    return rid


def open_error(wire, rid, code, *, timeout=5):
    result = wire.receive("rpc_error", rid, timeout=timeout, reject_unexpected=(OPENED, FRAME, CLOSED))
    assert result["requestType"] == OPEN and result["code"] == code, result


def text(wire, route, frame):
    wire.send(SEND, routeId=route, binary=False, data=json.dumps(frame, separators=(",", ":")))


def binary(wire, route, payload=b"fixture"):
    route = route.encode("utf-8")
    wire._send(2, b"\x30" + len(route).to_bytes(2, "big") + route + payload)


def receive_frame(wire, route, *, timeout=5):
    result = wire.receive(FRAME, timeout=timeout, reject_unexpected=(OPENED, CLOSED, "rpc_error"))
    assert result["subscriptionId"] == route and result["binary"] is False, result
    return json.loads(result["data"])


def closed(wire, route, code):
    result = wire.receive(CLOSED, timeout=5, reject_unexpected=(OPENED, FRAME, "rpc_error"))
    assert (result["subscriptionId"], result["code"]) == (route, code), result


def hello(wire, route, **extra):
    text(wire, route, {"type": "hello", "clientId": "inner-fixture", "clientType": "cli",
                       "protocolVersion": 1, **extra})


def ready(wire, server, rid, *, send_hello=True, **extra):
    opened = wire.receive(OPENED, timeout=12, reject_unexpected=(FRAME, CLOSED, "rpc_error"))
    assert opened["requestId"] == rid, opened
    route = opened["routeId"]
    if send_hello:
        hello(wire, route, **extra)
        frame = receive_frame(wire, route)
        assert frame["type"] == "session" and frame["message"]["type"] == "status", frame
        info = frame["message"]["payload"]
        assert info["status"] == "server_info" and info["serverId"] == server, info
        assert info["features"].get("workspaceMultiplicity") is True, info
        assert not info["features"].get("pilsnerPairedHostRoutes"), info
    return route


def routed_ping(wire, route):
    rid = uuid4().hex
    text(wire, route, {"type": "session", "message": {"type": "ping", "requestId": rid}})
    reply = receive_frame(wire, route)
    assert reply["type"] == "session" and reply["message"]["type"] == "pong", reply
    assert reply["message"]["payload"]["requestId"] == rid, reply


@contextmanager
def pause(child):
    # Pause only the fixture process to make a pending operation deterministic.
    child.send_signal(signal.SIGSTOP)
    try:
        # Sending SIGSTOP alone does not guarantee the peer has stopped reading.
        pid, status = os.waitpid(child.pid, os.WUNTRACED)
        assert pid == child.pid and os.WIFSTOPPED(status) and os.WSTOPSIG(status) == signal.SIGSTOP
        yield
    finally:
        child.send_signal(signal.SIGCONT)


def exercise(binary_path, root):
    relay_path = binary_path.with_name("pilsner-relay")
    local, destination = root / "local", root / "destination"
    password = "fixture-paired-password-" + uuid4().hex
    password_file = root / "password"
    password_file.write_text(password + "\n", encoding="utf-8")
    env = {
        "HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
        "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
    }

    def cli(home, *args, source=None):
        result = subprocess.run([binary_path, "--home", home, "--json", *args], input=source,
                                text=True, capture_output=True, env=env, cwd=root, timeout=35)
        assert result.returncode == 0, "Fixture CLI failed: " + str(args[:2])
        return json.loads(result.stdout)

    with ExitStack() as stack:
        relay = stack.enter_context(subprocess.Popen(
            [relay_path, "--listen", "127.0.0.1:0"], stderr=subprocess.PIPE, text=True, env=env,
        ))

        def stop_relay():
            if relay.poll() is None:
                relay.terminate()
                try:
                    relay.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    relay.kill()
                    relay.wait(timeout=5)

        stack.callback(stop_relay)
        with selectors.DefaultSelector() as waiting:
            waiting.register(relay.stderr, selectors.EVENT_READ)
            assert waiting.select(timeout=20), "Relay did not report its address"
            listening = relay.stderr.readline().strip().split()[-1]
        assert listening.startswith("127.0.0.1:")

        def start(home, **config):
            home.mkdir(mode=0o700)
            (home / "config.json").write_text(json.dumps({
                "listen": "127.0.0.1:0",
                "providers": {name: {"disabled": True, "probe": False}
                              for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
                **config,
            }), encoding="utf-8")
            host = stack.enter_context(FixtureHost(binary_path, home, env))
            return host, host.start()

        _, manager = start(local, passwordFile=str(password_file))
        remote, peer = start(destination, relayUrl="ws://" + listening, providers={
            "codex": {"command": "/bin/false", "probe": False},
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
        })
        remote_id = peer["serverId"]
        checkout = root / "waiting"
        checkout.mkdir()
        workspace = cli(destination, "workspace", "create", checkout)["id"]
        agent = cli(destination, "rpc", "agent.create",
                    json.dumps({"workspaceId": workspace, "provider": "codex"}))["id"]
        remote.stop()
        # Seed the same durable waiting state used by the direct socket fixture.
        with closing(sqlite3.connect(destination / "data/pilsner.db")) as db, db:
            assert db.execute("UPDATE agents SET status='waiting' WHERE id=?", (agent,)).rowcount == 1
            db.executemany(
                "INSERT INTO timeline(agent_id,seq,kind,data) VALUES (?,?,'reasoning_delta',?)",
                [(agent, i, json.dumps({"text": value})) for i, value in enumerate(("fixture ", "reasoning"), 1)],
            )
        assert remote.start()["serverId"] == remote_id
        invitation = cli(destination, "host", "invite")["invitation"]
        entry = cli(local, "host", "pair", "--name", "wire-fixture-owner", source=invitation)
        assert entry["id"] == remote_id and entry["scope"] == "observe", "Expected an Observe pairing"
        token = (local / "runtime/local-credential").read_text().strip()
        first = stack.enter_context(Wire(manager["listen"], token, "route-owner-first"))
        second = stack.enter_context(Wire(manager["listen"], token, "route-owner-second"))
        visitor = stack.enter_context(PasswordWire(manager["listen"], password))
        for wire in (first, second):
            assert wire.server_info["features"]["pilsnerPairedHostRoutes"] is True
        open_error(visitor, opening(visitor, remote_id, "visitor"), "forbidden")
        ping(visitor, quiet=True)
        open_error(first, opening(first, "srv_unrecognized_fixture", "unknown-host"), "host_unknown")

        # Keep the open pending at the relay, then use scope conflicts to prove
        # which socket can cancel it before any open result is emitted.
        with pause(relay):
            cancelled = opening(first, remote_id, "pending")
            open_error(first, opening(first, remote_id, "pending"), "invalid_request")
            second.send(CLOSE, scopeId="pending")
            ping(second, quiet=True)
            open_error(first, opening(first, remote_id, "pending"), "invalid_request")
            first.send(CLOSE, scopeId="pending")
            replacement = opening(first, remote_id, "pending")
        active = ready(first, remote_id, replacement)
        assert cancelled != replacement
        sibling = ready(second, remote_id, opening(second, remote_id, "second"),
                        capabilities={"workspace_waiting_status": True, "reasoning_merge_enum": True})
        for wire, route, expected in [(first, active, "running"), (second, sibling, "waiting")]:
            for method in ("fetch_workspace", "fetch_workspaces"):
                message = {"type": method + "_request", "requestId": uuid4().hex}
                if method == "fetch_workspace":
                    message["workspaceId"] = workspace
                text(wire, route, {"type": "session", "message": message})
                reply = receive_frame(wire, route)["message"]
                assert reply["type"] == method + "_response"
                payload = reply["payload"]
                assert payload["requestId"] == message["requestId"]
                row = payload["workspace"] if method == "fetch_workspace" else payload["entries"][0]
                assert row["id"] == workspace and row["status"] == expected
            text(wire, route, {"type": "session", "message": {
                "type": "fetch_agent_timeline_request", "requestId": "projected",
                "agentId": agent, "projection": "projected",
            }})
            history = receive_frame(wire, route)["message"]
            assert history["type"] == "fetch_agent_timeline_response"
            entry, = history["payload"]["entries"]
            assert entry["item"] == {"type": "reasoning", "text": "fixture reasoning"}
            assert entry["collapsed"] == (["reasoning_merge"] if wire is second else [])
            assert (entry["seqStart"], entry["seqEnd"]) == (1, 2)

        extra = [ready(first, remote_id, opening(first, remote_id, f"extra-{i}")) for i in range(3)]
        assert len({active, sibling, *extra}) == 5
        open_error(first, opening(first, remote_id, "too-many"), "resource_limit")
        first.send(CLOSE, routeId=extra.pop())
        released = ready(first, remote_id, opening(first, remote_id, "released-slot"))
        for route in [*extra, released]:
            first.send(CLOSE, routeId=route)
        ping(first, quiet=True)

        for unowned in (active, UNKNOWN):
            second.send(CLOSE, routeId=unowned)
            text(second, unowned, {"type": "ping"})
            binary(second, unowned)
        ping(second, quiet=True)
        routed_ping(first, active)
        routed_ping(second, sibling)

        unchecked = ready(first, remote_id, opening(first, remote_id, "inner-auth"), send_hello=False)
        hello(first, unchecked, auth={"kind": "localCredential", "token": "synthetic-inner-credential"})
        closed(first, unchecked, "invalid_request")
        routed_ping(first, active)
        routed_ping(second, sibling)

        first._send(2, b"\x30\x00\x05a")  # Truncated route header, without an address.
        ping(first, quiet=True)
        routed_ping(first, active)
        binary(first, active)
        closed(first, active, "unsupported_capability")
        ping(first, quiet=True)
        routed_ping(second, sibling)

        compressed = ready(first, remote_id, opening(first, remote_id, "encoded"),
                           capabilities={"binary_chunking_v1": True, "frame_codecs": ["deflate-raw"]})
        req = json.dumps({"type": "session", "message": {"type": "ping", "requestId": "encoded-ping"}}).encode()
        payload = zlib.compress(req, wbits=-15)
        binary(first, compressed, b"\x31\x01\x00\x05" + payload[:4])
        binary(first, compressed, b"\x31\x01\x00\x06" + payload[4:])
        assert receive_frame(first, compressed)["message"]["payload"]["requestId"] == "encoded-ping"
        # A valid frame that expands just past this route's logical input limit closes only this route.
        oversized = zlib.compress(b" " * (32 * 1024 + 1), wbits=-15)
        binary(first, compressed, b"\x31\x01\x00\x07" + oversized)
        closed(first, compressed, "invalid_request")
        ping(first, quiet=True)
        routed_ping(second, sibling)

        too_large = ready(first, remote_id, opening(first, remote_id, "too-large"))
        first.send(SEND, routeId=too_large, binary=False, data="x" * (32 * 1024 + 1))
        closed(first, too_large, "invalid_request")
        malformed = ready(first, remote_id, opening(first, remote_id, "malformed"))
        first.send(SEND, routeId=malformed, binary=False, data="{")
        closed(first, malformed, "invalid_request")

        saturated = ready(first, remote_id, opening(first, remote_id, "queue"))
        with pause(remote.child):
            # Every request requires a read on the stopped peer. Ping can be
            # answered locally and cannot establish backpressure on this route.
            for index in range(7):
                text(first, saturated, {"type": "session", "message": {
                    "type": "fetch_workspace_request", "requestId": f"paused-peer-{index}",
                    "workspaceId": workspace,
                }})
            closed(first, saturated, "resource_limit")
        abandoned = ready(first, remote_id, opening(first, remote_id, "socket-cleanup"))
        routed_ping(first, abandoned)
        first.close()
        second.send(CLOSE, routeId=abandoned)
        text(second, abandoned, {"type": "ping"})
        ping(second, quiet=True)
        routed_ping(second, sibling)
        second.send(CLOSE, routeId=sibling)
        ping(second, quiet=True)
    print("PASS: paired route ownership, cancellation, bounds, handshake refusal and cleanup")


if __name__ == "__main__":
    assert len(sys.argv) == 2, "usage: paired_route_wire_journey.py /absolute/path/to/pilsner"
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-paired-route-wire-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
