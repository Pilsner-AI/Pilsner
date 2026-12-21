#!/usr/bin/env python3
"""Check that an unconfirmed worker drain survives restart and requires an explicit retry."""

import argparse
import json
import os
from pathlib import Path
import socketserver
import struct
import subprocess
import sys
import tempfile
import threading
from uuid import uuid4

from daemon_password_journey import ping
from mcp_voice_journey import Wire
from service_journey import eventually


SOCKET_NAME = "p-0123456789abcdef"
RESTART = "restart_server_request"
STATUS = "daemon.get_status"


def peer(runtime):
    endpoint = runtime / SOCKET_NAME
    marker = endpoint.with_suffix(".live")
    record = runtime / "worker.json"
    commits = runtime / "fixture-commit-count"
    stop = runtime / "fixture-stop"
    token = uuid4().hex + uuid4().hex
    done = threading.Event()
    reserve = threading.Lock()
    capabilities = {
        "script_capability": "scripts",
        "script_inventory_capability": "script_inventory",
        "terminal_tools_capability": "terminal_tools",
        "terminal_activity_capability": "terminal_activity",
        "terminal_drain_capability": "terminal_drain",
    }

    class Handler(socketserver.StreamRequestHandler):
        def receive(self):
            size = self.rfile.read(4)
            if len(size) != 4:
                return None
            size = struct.unpack(">I", size)[0]
            assert 0 < size < 32_768, "Invalid fixture frame size"
            return json.loads(self.rfile.read(size))

        def send(self, kind, **fields):
            body = json.dumps({"type": kind, **fields}).encode()
            self.wfile.write(struct.pack(">I", len(body)) + body)
            self.wfile.flush()

        def handle(self):
            hello = self.receive()
            if not hello or hello.get("version") != 1 or hello.get("token") != token:
                return
            self.send("authenticated", **{reply: True for offer, reply in capabilities.items()
                                          if hello.get(offer) is True})
            request = self.receive()
            if not request:
                return
            kind = request.get("type")
            if kind == "list":
                self.send("listed", terminals=[])
            elif kind == "script_inventory":
                self.send("script_inventory", workspaces={})
            elif kind == "observe_activity":
                self.send("ok")
                self.rfile.read(1)
            elif kind == "prepare_drain" and hello.get("terminal_drain_capability"):
                if not reserve.acquire(blocking=False):
                    self.send("error", message="Fixture worker already reserved")
                    return
                try:
                    swap = runtime / "fixture-replace-registration"
                    if swap.exists():
                        # Identical contents under a different inode must invalidate this reservation.
                        swap.replace(record)
                    self.send("drain_prepared", terminals=[], scripts={})
                    if self.receive() != {"type": "commit_drain"}:
                        return
                    count = int(commits.read_text()) + 1
                    draft = commits.with_suffix(".next")
                    draft.write_text(str(count))
                    draft.replace(commits)
                    if count == 1:
                        # The worker accepted commit, but the controller cannot confirm it.
                        return
                    assert count == 2, "The controller silently retried the drain"
                    record.unlink()
                    endpoint.unlink()
                    marker.unlink()
                    self.send("drain_committed")
                    done.set()
                finally:
                    reserve.release()
            else:
                self.send("error", message="Unexpected fixture worker request")

    class Server(socketserver.ThreadingUnixStreamServer):
        daemon_threads = True
        timeout = 0.15

    with Server(str(endpoint), Handler) as server:
        endpoint.chmod(0o600)
        marker.touch(mode=0o600, exist_ok=False)
        commits.write_text("0")
        draft = record.with_suffix(".new")
        with draft.open("x") as output:
            json.dump({"version": 1, "pid": os.getpid(), "endpoint": str(endpoint), "token": token}, output)
        draft.replace(record)
        try:
            while not done.is_set() and not stop.exists():
                server.handle_request()
        finally:
            for path in (record, marker, endpoint):
                path.unlink(missing_ok=True)


def exercise(binary, root):
    home = root / "home"
    home.mkdir(mode=0o700)
    runtime = home / "runtime"
    endpoint_file = runtime / "endpoint.json"
    record = runtime / "worker.json"
    commits = runtime / "fixture-commit-count"
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {adapter: {"disabled": True, "probe": False}
                      for adapter in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }))
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2"}

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args], env=env, cwd=root,
                                stdin=subprocess.DEVNULL, capture_output=True, timeout=65)
        assert result.returncode == 0, f"Isolated daemon {args[:2]} failed"
        return json.loads(result.stdout)

    def endpoint():
        try:
            return json.loads(endpoint_file.read_bytes())
        except FileNotFoundError:
            return None

    def credential():
        return (runtime / "local-credential").read_text().strip()

    def status(owner):
        request_id = str(uuid4())
        owner.send(STATUS + ".request", requestId=request_id, includeProviders=False)
        return owner.receive(STATUS + ".response", request_id, timeout=15)

    def request_restart(owner, *, close):
        request_id = str(uuid4())
        owner.send(RESTART, requestId=request_id, killTerminals=close)
        return request_id

    def replacement(previous, old_token):
        updated = eventually("replacement endpoint", endpoint,
                             lambda row: row is not None and row["pid"] != previous["pid"], timeout=60)
        assert updated["serverId"] == previous["serverId"]
        assert updated["listen"] == previous["listen"]
        assert credential() != old_token, "Replacement credential did not rotate"
        return updated

    fixture = None
    replacing = None
    try:
        cli("daemon", "start")
        initial = endpoint()
        assert initial and initial["listen"].startswith("127.0.0.1:")
        first_token = credential()
        fixture = subprocess.Popen([sys.executable, "-B", Path(__file__).resolve(), "--peer", runtime],
                                   env=env, cwd=root, stdin=subprocess.DEVNULL,
                                   stdout=subprocess.DEVNULL)
        eventually("fake worker publishes its registration", record.exists, bool)
        original = record.read_bytes()
        worker = json.loads(original)
        assert worker["pid"] == fixture.pid, "Registration did not name our child"
        assert worker["endpoint"] == str(runtime / SOCKET_NAME)

        def assert_safe(payload):
            body = json.dumps(payload)
            assert not any(value in body for value in (worker["token"], first_token, credential(),
                                                        str(root), SOCKET_NAME, "Traceback")), (
                "Terminal cleanup response exposed private controller metadata"
            )

        def uncertainty(view):
            assert_safe(view)
            pending = view["terminalCleanupUnconfirmed"]
            assert len(pending) == 1, "Expected one unconfirmed worker"
            assert pending[0]["pid"] == fixture.pid and pending[0]["role"] == "terminal-worker"
            return pending

        with Wire(initial["listen"], first_token, str(uuid4())) as owner:
            swap = runtime / "fixture-replace-registration"
            swap.write_bytes(original)
            request_id = request_restart(owner, close=True)
            error = owner.receive("rpc_error", request_id, timeout=20)
            assert_safe(error)
            assert error["requestType"] == RESTART and error["code"] == "terminal_cleanup_unavailable"
            assert not swap.exists() and record.read_bytes() == original
            assert status(owner)["terminalCleanupUnconfirmed"] == []
            assert not (runtime / "terminal-drain.json").exists()
            assert commits.read_text() == "0" and endpoint() == initial
            print("PASS: replacing a registration before commit cancelled the reservation without draining")

            request_id = request_restart(owner, close=True)
            error = owner.receive("rpc_error", request_id, timeout=20)
            assert_safe(error)
            assert error["requestType"] == RESTART and error["code"] == "terminal_cleanup_unconfirmed"
            ping(owner)
            original_uncertainty = uncertainty(status(owner))
            assert endpoint() == initial and credential() == first_token
            assert record.read_bytes() == original and fixture.poll() is None
            assert commits.read_text() == "1", "Lost commit was retried"

            replacing = initial["pid"]
            request_id = request_restart(owner, close=False)
            assert owner.receive("status", request_id, timeout=20)["status"] == "restart_requested"
        preserved = replacement(initial, first_token)
        replacing = None
        second_token = credential()
        with Wire(preserved["listen"], second_token, str(uuid4())) as owner:
            assert uncertainty(status(owner)) == original_uncertainty
            assert record.read_bytes() == original and fixture.poll() is None
            assert commits.read_text() == "1", "Regular restart retried terminal cleanup"
            replacing = preserved["pid"]
            request_id = request_restart(owner, close=True)
            assert owner.receive("status", request_id, timeout=20)["status"] == "restart_requested"
            assert not record.exists(), "Successful reply preceded worker registration removal"

        assert fixture.wait(timeout=10) == 0, "Confirmed worker did not exit cleanly"
        assert commits.read_text() == "2", "Explicit retry did not confirm exactly one drain"
        updated = replacement(preserved, second_token)
        replacing = None
        with Wire(updated["listen"], credential(), str(uuid4())) as owner:
            ping(owner)
            view = status(owner)
            assert_safe(view)
            assert view["terminalCleanupUnconfirmed"] == []
            assert not record.exists() and not (runtime / SOCKET_NAME).exists()
        print("PASS: lost terminal drain reply remained unconfirmed through restart and cleared only on explicit retry")
    finally:
        try:
            if fixture is not None and fixture.poll() is None:
                (runtime / "fixture-stop").touch()
                fixture.wait(timeout=10)
        finally:
            try:
                if replacing is not None:
                    eventually("replacement settles before fixture cleanup", endpoint,
                               lambda row: row is not None and row["pid"] != replacing, timeout=15)
            finally:
                if endpoint_file.exists():
                    cli("daemon", "stop", "--timeout", "50")


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", type=Path)
    parser.add_argument("--peer", type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.peer is not None:
        peer(args.peer)
    elif args.binary is not None:
        with tempfile.TemporaryDirectory(prefix="pilsner-lost-drain-") as directory:
            exercise(args.binary.resolve(strict=True), Path(directory).resolve())
    else:
        parser.error("pass the integrated pilsner executable")
