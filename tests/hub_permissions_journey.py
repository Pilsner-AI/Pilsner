#!/usr/bin/env python3
"""Exercise review-bound Hub permission revocation using a synthetic loopback Hub."""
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

from daemon_password_journey import PasswordWire
from hub_status_journey import REQUEST, RESPONSE
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

UPDATE = "hub.management.daemon.permissions.update.request"
UPDATED = "hub.management.daemon.permissions.update.response"
FEATURE = "pilsnerHubRevokeExecutionAfterStatus"
REVOKE = {"grant": [], "revoke": ["hub.execute"]}
WORKSPACE = "private-fixture-workspace"
UNCERTAIN = "hub_permissions_unconfirmed"


def write(path, value):
    draft = path.with_suffix(".new")
    draft.write_text(json.dumps(value))
    draft.replace(path)


def exercise(binary, root, sdk):
    home = root / "home"
    home.mkdir()
    registration = home / "hub-worker.json"
    remote = root / "remote.json"
    password = "hub-permissions-fixture-" + uuid4().hex
    bearer = uuid4().hex * 2
    worker = str(uuid4())
    wrong_worker = str(uuid4())
    pw_file = home / "password"
    pw_file.write_text(password)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(pw_file),
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("codex", "claude", "copilot", "omp", "opencode", "pi")},
    }))
    env = {"HOME": str(root), "PATH": os.environ.get("PATH", os.defpath),
           "TMPDIR": str(root), "LANG": "C.UTF-8"}
    puts, gets, unexpected = [], [], []
    release = Event()
    observed = []
    mode = "normal"
    errors = []

    class Hub(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def valid(self, suffix=""):
            return (self.path == f"/v1/workers/{worker}{suffix}"
                    and self.headers.get("Authorization") == "Bearer " + bearer)

        def respond(self, body, code=200):
            data = json.dumps(body).encode()
            self.send_response(code)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            try:
                self.wfile.write(data)
            except (BrokenPipeError, ConnectionResetError):
                pass

        def do_GET(self):
            valid = self.valid()
            gets.append(valid)
            self.respond(json.loads(remote.read_text()) if valid else {}, 200 if valid else 401)

        def do_PUT(self):
            valid = self.valid("/permissions")
            data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            puts.append((valid, data))
            current = json.loads(remote.read_text())
            if not valid or data != {"expectedRevision": current["grantRevision"], "workspaces": []}:
                self.respond({}, 409)
                return
            action = mode
            # Observe the pause at the remote effect, not after a scheduler-dependent wait.
            observed.append((saved() == pending, len(gets)))
            next_row = {**current, "grantRevision": current["grantRevision"] + 1, "workspaces": []}
            write(remote, next_row)
            if action == "lost":
                self.close_connection = True
            elif action == "timeout":
                release.wait(12)
                self.respond(next_row)
            elif action == "wrong-worker":
                self.respond({**next_row, "id": wrong_worker})
            else:
                self.respond(next_row)

        def reject(self):
            unexpected.append(self.command)
            self.respond({}, 405)

        do_DELETE = reject
        do_POST = reject

    class Server(ThreadingHTTPServer):
        def handle_error(self, *_):
            errors.append(True)

    with Server(("127.0.0.1", 0), Hub) as server:
        thread = Thread(target=server.serve_forever, kwargs={"poll_interval": .05}, daemon=True)
        thread.start()
        origin = f"http://127.0.0.1:{server.server_port}"
        local = {"version": 1, "origin": origin, "id": worker, "name": "fixture-worker",
                 "token": bearer, "grantRevision": 2, "workspaces": [WORKSPACE]}
        pending = {**local, "pendingWorkspaces": []}
        revoked = {**local, "grantRevision": 3, "workspaces": []}
        initial_remote = {key: local[key] for key in ("id", "name", "workspaces", "grantRevision")}
        initial_remote.update(lastSeenMs=10, private=bearer, location=str(root))

        def reset():
            write(registration, local)
            write(remote, initial_remote)

        def saved():
            return json.loads(registration.read_text())

        def private(value):
            text = json.dumps(value)
            assert not any(secret in text for secret in (password, bearer, credential, str(root), WORKSPACE)), (
                "Hub management exposed private fixture content"
            )

        def receive(peer, kind, rid):
            answer = peer.receive(kind, rid, timeout=12)
            private(answer)
            assert answer["requestId"] == rid
            return answer

        def status(peer, rid=None):
            rid = rid or str(uuid4())
            peer.send(REQUEST, requestId=rid)
            return rid, receive(peer, RESPONSE, rid)["status"]

        def expected(execution):
            return {"state": "connected", "daemonId": worker, "hubOrigin": origin,
                    "permissions": ["hub.execute"] if execution else [],
                    "connectedAt": None, "lastError": None}

        def review(peer):
            rid, view = status(peer)
            assert view == expected(True)
            return rid

        def rejection(peer, rid, code):
            answer = receive(peer, "rpc_error", rid)
            assert answer["requestType"] == UPDATE and answer["code"] == code, answer
            assert answer["error"]

        def reject(peer, rid, code, patch=REVOKE):
            peer.send(UPDATE, requestId=rid, **patch)
            rejection(peer, rid, code)

        def accept(peer, rid):
            peer.send(UPDATE, requestId=rid, **REVOKE)
            assert receive(peer, UPDATED, rid) == {"requestId": rid, "status": expected(False)}

        def connector_paused():
            launch = subprocess.run(
                [binary.with_name("pilsner-hub-connector"), "--saved", "--pilsner-home", home,
                 "--state", root / "connector", "--once"],
                cwd=root, env=env, capture_output=True, timeout=15,
            )
            assert launch.returncode != 0
            # The connector intentionally hides private registration error details.
            assert b"Saved Hub registration changed or is unavailable; connector stopped" in launch.stderr
            assert not any(secret.encode() in launch.stdout + launch.stderr
                           for secret in (password, bearer, credential))

        try:
            assert binary.with_name("pilsner-hub-connector").is_file()
            reset()
            with FixtureHost(binary, home, env) as daemon:
                listen = daemon.start()["listen"]
                credential = (home / "runtime/local-credential").read_text().strip()
                with Wire(listen, credential, str(uuid4())) as owner, \
                        Wire(listen, credential, str(uuid4())) as other, PasswordWire(listen, password) as visitor:
                    assert owner.server_info["features"].get(FEATURE) is True
                    reject(visitor, str(uuid4()), "forbidden")
                    reject(owner, str(uuid4()), "hub_status_required")
                    obsolete = review(owner)
                    rid = review(owner)
                    reject(owner, obsolete, "hub_status_required")
                    reject(other, rid, "hub_status_required")
                    reject(owner, rid, "invalid_request", {"revoke": "hub.execute"})
                    reject(owner, rid, "invalid_request", {**REVOKE, "worker": wrong_worker})
                    reject(owner, rid, "unsupported", {"grant": ["hub.execute"], "revoke": []})
                    reject(owner, rid, "unsupported", {"grant": ["workspace.read"], "revoke": ["hub.execute"]})
                    assert not puts and saved() == local
                    rid = review(owner)
                    write(registration, local)
                    reject(owner, rid, "hub_status_required")
                    assert not puts and saved() == local

                    for action in ("lost", "timeout", "wrong-worker"):
                        reset()
                        mode = action
                        release.clear()
                        rid = review(owner)
                        before = len(puts)
                        owner.send(UPDATE, requestId=rid, **REVOKE)
                        try:
                            rejection(owner, rid, UNCERTAIN)
                        finally:
                            release.set()
                        assert len(observed) == before + 1, f"Expected one reviewed PUT for {action}"
                        paused, reads_at_put = observed[before]
                        assert paused, "Connector was not paused before the remote effect"
                        assert saved() == pending
                        reject(owner, rid, "hub_status_required")
                        _, uncertain = status(owner)
                        assert uncertain["state"] == "reconnecting" and uncertain["permissions"] == []
                        connector_paused()
                        assert (len(puts), len(gets)) == (before + 1, reads_at_put), (
                            "Uncertain edit was retried or checked without explicit authorization"
                        )
                        reconcile, _ = status(owner)
                        accept(owner, reconcile)
                        assert len(puts) == before + 1, "Reconciliation repeated a committed PUT"
                        assert saved() == revoked
                        assert status(owner)[1] == expected(False)

                    reset()
                    mode = "normal"
                    rid = review(owner)
                    accept(owner, rid)
                    assert saved() == revoked
                    assert status(owner)[1] == expected(False)
                    reject(owner, rid, "hub_status_required")
                    assert status(owner, rid)[1] == expected(False)
                    reject(owner, rid, "hub_status_required")

                if sdk:
                    node = shutil.which("node")
                    assert node, "Frozen SDK qualification requires Node"
                    reset()
                    subprocess.run([node, Path(__file__).with_name("hub_permissions_codec.mjs"), *sdk,
                                    listen, origin, worker, registration, remote],
                                   env=env | {"HUB_PERMISSIONS_FIXTURE_CREDENTIAL": credential},
                                   cwd=root, check=True, timeout=180)
                    assert saved() == revoked

            assert not unexpected and not errors, "Unexpected request or error on synthetic Hub"
            assert all(gets)
            assert puts == [(True, {"expectedRevision": 2, "workspaces": []})] * (6 if sdk else 4)
            assert len(observed) == len(puts) and all(paused for paused, _ in observed)
        finally:
            release.set()
            server.shutdown()
            thread.join(timeout=5)
    print("PASS: reviewed Hub execution revocation, paused connector, explicit reconciliation and no retry")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="hub-permissions-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(),
                 [path.resolve(strict=True) for path in args.sdk] if args.sdk else None)
