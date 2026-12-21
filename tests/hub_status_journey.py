#!/usr/bin/env python3
"""Exercise owner Hub status through a real daemon and fake loopback Hub."""
import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from threading import Event, Thread
from uuid import uuid4

from daemon_password_journey import PasswordWire, ping
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

REQUEST = "hub.management.daemon.get_status.request"
RESPONSE = "hub.management.daemon.get_status.response"


def exercise(binary, root, sdk):
    home = root / "home"
    home.mkdir()
    password = "hub-fixture-" + uuid4().hex
    pw_file = home / "fixture-password"
    pw_file.write_text(password)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(pw_file),
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }))
    env = {"HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8"}
    state = {"code": 200, "wrong_revision": False, "slow": False}
    reached, unblock = Event(), Event()
    received = []
    worker = str(uuid4())
    bearer = uuid4().hex * 2

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            received.append((self.path == f"/v1/workers/{worker}",
                             self.headers.get("Authorization") == "Bearer " + bearer))
            if state["slow"]:
                reached.set()
                unblock.wait(4)
            body = json.dumps({
                "id": worker, "name": "fixture-worker", "workspaces": ["fixture-workspace"],
                "grantRevision": 3 if state["wrong_revision"] else 2, "lastSeenMs": 10,
                "private": bearer, "location": str(root),
            }).encode()
            self.send_response(state["code"])
            self.send_header("Content-Length", str(len(body)))
            if state["code"] == 302:
                self.send_header("Location", f"{origin}/not-a-worker")
            self.end_headers()
            try:
                self.wfile.write(body)
            except BrokenPipeError:
                pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as fake:
        thread = Thread(target=fake.serve_forever, daemon=True)
        thread.start()
        origin = "http://127.0.0.1:" + str(fake.server_port)
        registration = home / "hub-worker.json"
        saved = {
            "version": 1, "origin": origin, "id": worker, "name": "fixture-worker",
            "token": bearer, "workspaces": ["fixture-workspace"], "grantRevision": 2,
        }

        def write(data):
            next_file = registration.with_suffix(".tmp")
            next_file.write_text(json.dumps(data))
            next_file.replace(registration)

        def send(peer):
            rid = str(uuid4())
            peer.send(REQUEST, requestId=rid)
            return rid

        def receive(peer, rid):
            result = peer.receive(RESPONSE, rid, timeout=10)
            assert result["requestId"] == rid
            text = json.dumps(result)
            assert all(secret not in text for secret in (password, bearer, str(root), "fixture-workspace"))
            return result["status"]

        def status(peer):
            return receive(peer, send(peer))

        try:
            with FixtureHost(binary, home, env) as daemon:
                endpoint = daemon.start()
                listen = endpoint["listen"]
                local = (home / "runtime/local-credential").read_text().strip()
                with Wire(listen, local, str(uuid4())) as owner, PasswordWire(listen, password) as visitor:
                    assert owner.server_info["features"]["hubRelationship"] is True
                    denied = visitor.receive("rpc_error", send(visitor), timeout=5)
                    assert denied["code"] == "forbidden"
                    assert status(owner) == {"state": "not_connected", "daemonId": None,
                                             "hubOrigin": None, "permissions": [],
                                             "connectedAt": None, "lastError": None}
                    assert not registration.exists() and received == []
                    write({k: saved[k] for k in ("version", "name", "origin", "workspaces")})
                    pending = status(owner)
                    assert pending["state"] == "reconnecting" and not pending["permissions"]
                    write({**saved, "pendingWorkspaces": []})
                    pending = status(owner)
                    assert pending["state"] == "reconnecting" and not pending["permissions"]
                    assert not received
                    write(saved)
                    state["slow"] = True
                    rid = send(owner)
                    assert reached.wait(3), "Remote status probe did not start"
                    # The response is held behind the synthetic Hub gate.
                    ping(owner)
                    unblock.set()
                    state["slow"] = False
                    connected = receive(owner, rid)
                    assert connected == {"state": "connected", "daemonId": worker, "hubOrigin": origin,
                                         "permissions": ["hub.execute"], "connectedAt": None,
                                         "lastError": None}
                    for code, mismatch in ((404, False), (302, False), (200, True)):
                        state.update(code=code, wrong_revision=mismatch)
                        unavailable = status(owner)
                        assert unavailable["state"] == "reconnecting" and unavailable["lastError"]
                        assert unavailable["permissions"] == []
                    state.update(code=200, wrong_revision=False)
                    (home / "wrong-record").write_text(json.dumps(saved))
                    registration.unlink()
                    registration.symlink_to(home / "wrong-record")
                    assert status(owner)["state"] == "reconnecting"
                    registration.unlink()
                    write(saved)
                if sdk:
                    node = shutil.which("node")
                    assert node
                    subprocess.run([
                        node, Path(__file__).with_name("hub_status_codec.mjs"), *sdk, listen, worker, origin,
                    ], env=env | {"HUB_STATUS_FIXTURE_CREDENTIAL": local}, check=True, timeout=180)
                assert json.loads(registration.read_text()) == saved
            assert received and all(path_ok and auth_ok for path_ok, auth_ok in received)
        finally:
            unblock.set()
            fake.shutdown()
            thread.join(timeout=5)
    print("PASS: owner Hub status, exact verification, stale state, nonblocking reply, and access")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-hub-status-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
