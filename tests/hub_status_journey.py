#!/usr/bin/env python3
"""Exercise owner Hub relationship controls through a daemon and fake loopback Hub."""
import argparse
import fcntl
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
DISCONNECT = "hub.management.daemon.disconnect.request"
DISCONNECTED = "hub.management.daemon.disconnect.response"
FEATURE = "pilsnerHubDisconnectAfterStatus"
LOCAL_ONLY = "Local registration removed without contacting Hub. Revoke the worker on Hub separately."
ABSENT = {"state": "not_connected", "daemonId": None, "hubOrigin": None,
          "permissions": [], "connectedAt": None, "lastError": None}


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
    state = {"code": 200, "wrong_revision": False, "slow": False, "delete_code": 204, "delete_slow": False}
    reached, unblock = Event(), Event()
    received = []
    deleted = []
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

        def do_DELETE(self):
            deleted.append((self.path == f"/v1/workers/{worker}",
                            self.headers.get("Authorization") == "Bearer " + bearer))
            if state["delete_slow"]:
                reached.set()
                unblock.wait(8)
            code = state["delete_code"]
            if code is None:
                self.close_connection = True
                return
            self.send_response(code)
            if code == 302:
                self.send_header("Location", f"{origin}/wrong-worker")
            self.send_header("Content-Length", "0")
            self.end_headers()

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

        def checked(peer, kind, rid):
            result = peer.receive(kind, rid, timeout=10)
            assert result["requestId"] == rid
            text = json.dumps(result)
            assert all(secret not in text for secret in (password, bearer, str(root), "fixture-workspace"))
            return result

        def receive(peer, rid):
            return checked(peer, RESPONSE, rid)["status"]

        def observe(peer):
            rid = send(peer)
            receive(peer, rid)
            return rid

        def reject(peer, rid, code, **kwargs):
            peer.send(DISCONNECT, requestId=rid, **kwargs)
            reply = checked(peer, "rpc_error", rid)
            assert reply["requestType"] == DISCONNECT and reply["code"] == code, reply

        def remove(peer, rid, **kwargs):
            peer.send(DISCONNECT, requestId=rid, **kwargs)
            return checked(peer, DISCONNECTED, rid)

        def status(peer):
            return receive(peer, send(peer))

        try:
            with FixtureHost(binary, home, env) as daemon:
                endpoint = daemon.start()
                listen = endpoint["listen"]
                local = (home / "runtime/local-credential").read_text().strip()
                with Wire(listen, local, str(uuid4())) as owner, PasswordWire(listen, password) as visitor:
                    assert owner.server_info["features"]["hubRelationship"] is True
                    assert owner.server_info["features"][FEATURE] is True
                    reject(visitor, str(uuid4()), "forbidden", force=True)
                    denied = visitor.receive("rpc_error", send(visitor), timeout=5)
                    assert denied["code"] == "forbidden"
                    assert status(owner) == ABSENT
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

                    # Disconnect has no target on the wire; only a fresh matching
                    # observation on this socket can authorize an effect.
                    reject(owner, str(uuid4()), "hub_status_required")
                    obsolete = observe(owner)
                    active = observe(owner)
                    reject(owner, obsolete, "hub_status_required", force=True)
                    with Wire(listen, local, str(uuid4())) as other_owner:
                        reject(other_owner, active, "hub_status_required", force=True)
                    reject(owner, active, "invalid_request", force="true")
                    with (home / ".hub-worker.lock").open("wb") as lock:
                        fcntl.flock(lock, fcntl.LOCK_EX)
                        reject(owner, active, "hub_registration_unavailable")
                    reject(owner, active, "hub_status_required")
                    rid = observe(owner)
                    write(saved)  # Even identical contents in a replacement file are a new target.
                    reject(owner, rid, "hub_status_required", force=True)
                    assert deleted == [] and json.loads(registration.read_text()) == saved

                    for code in (302, 404, None):
                        state["delete_code"] = code
                        count = len(deleted)
                        reject(owner, observe(owner), "hub_revocation_unconfirmed")
                        assert len(deleted) == count + 1
                        assert json.loads(registration.read_text()) == saved
                    state.update(delete_code=204, delete_slow=True)
                    reached.clear()
                    unblock.clear()
                    rid = observe(owner)
                    owner.send(DISCONNECT, requestId=rid)
                    assert reached.wait(3), "Remote revocation did not start"
                    # Even an out-of-band edit cannot turn the delayed 204 into
                    # permission to remove the replacement after the network call.
                    replacement = {**saved, "grantRevision": 7}
                    write(replacement)
                    ping(owner)
                    state["delete_slow"] = False
                    unblock.set()
                    reply = checked(owner, "rpc_error", rid)
                    assert reply["code"] == "hub_disconnect_unconfirmed", reply
                    assert json.loads(registration.read_text()) == replacement
                    reject(owner, rid, "hub_status_required", force=True)
                    write(saved)

                    rid = observe(owner)
                    assert remove(owner, rid) == {"requestId": rid, "status": ABSENT}
                    assert not registration.exists()
                    write(saved)
                    owner.send(REQUEST, requestId=rid)
                    receive(owner, rid)
                    reject(owner, rid, "hub_status_required")  # Used IDs cannot be rearmed.
                    assert json.loads(registration.read_text()) == saved

                    pending = {k: saved[k] for k in ("version", "name", "origin", "workspaces")}
                    write(pending)
                    count = len(deleted)
                    reject(owner, observe(owner), "hub_enrollment_unconfirmed")
                    rid = observe(owner)
                    assert remove(owner, rid, force=True) == {
                        "requestId": rid, "status": ABSENT, "warning": LOCAL_ONLY,
                    }
                    assert not registration.exists() and len(deleted) == count
                    absent = observe(owner)
                    assert remove(owner, absent, force=True) == {"requestId": absent, "status": ABSENT}
                    absent = observe(owner)
                    write(saved)
                    reject(owner, absent, "hub_status_required", force=True)
                if sdk:
                    node = shutil.which("node")
                    assert node
                    subprocess.run([
                        node, Path(__file__).with_name("hub_status_codec.mjs"), *sdk, listen, worker, origin,
                        registration,
                    ], env=env | {"HUB_STATUS_FIXTURE_CREDENTIAL": local}, check=True, timeout=180)
                assert json.loads(registration.read_text()) == saved
            assert received and all(path_ok and auth_ok for path_ok, auth_ok in received)
            assert len(deleted) == (7 if sdk else 5), deleted
            assert all(path_ok and auth_ok for path_ok, auth_ok in deleted)
        finally:
            unblock.set()
            fake.shutdown()
            thread.join(timeout=5)
    print("PASS: owner Hub status, exact verification, stale state, nonblocking reply, and access")
    print("PASS: fresh same-socket disconnect, explicit revocation, lost acknowledgment, changed registration, and force-local warning")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-hub-status-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
