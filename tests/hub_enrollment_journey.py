#!/usr/bin/env python3
"""Verify owner-only presence enrollment against a disposable loopback Hub."""
import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
from threading import Event, Thread
from uuid import uuid4

from daemon_password_journey import PasswordWire
from hub_status_journey import ABSENT, REQUEST, RESPONSE
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

CONNECT = "hub.management.daemon.connect.request"
CONNECTED = "hub.management.daemon.connect.response"
FEATURE = "pilsnerHubEnrollAfterStatus"
UNKNOWN = "hub_enrollment_unconfirmed"


def exercise(binary, root, sdk):
    home = root / "home"
    home.mkdir()
    registration = home / "hub-worker.json"
    password = "enrollment-fixture-" + uuid4().hex
    password_file = home / "password"
    password_file.write_text(password)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(password_file),
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("codex", "claude", "copilot", "omp", "opencode", "pi")},
    }))
    env = {"HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "PATH": os.environ.get("PATH", os.defpath)}
    tokens = [uuid4().hex + uuid4().hex for _ in range(6)]
    used, workers = set(), {}
    posts, gets, unexpected = [], [], []
    mode = "normal"
    entered, release = Event(), Event()

    class Hub(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def respond(self, body, code=200):
            data = json.dumps(body).encode()
            self.send_response(code)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            try:
                self.wfile.write(data)
            except (BrokenPipeError, ConnectionResetError):
                pass

        def bearer(self):
            return self.headers.get("Authorization", "").removeprefix("Bearer ")

        def do_POST(self):
            token = self.bearer()
            data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            valid = (self.path == "/v1/workers/enroll" and token in tokens and token not in used
                     and set(data) == {"name", "workspaces"} and data["workspaces"] == []
                     and re.fullmatch(r"daemon-[0-9a-f]{32}", data["name"]) is not None)
            posts.append(valid)
            if not valid:
                self.respond({}, 409)
                return
            used.add(token)
            worker_id, key = str(uuid4()), uuid4().hex + uuid4().hex
            action = mode
            workers[worker_id] = (key, data["name"], action)
            entered.set()
            if action == "lost":
                self.close_connection = True
                return
            if action == "hold":
                release.wait(8)
            self.respond({"id": worker_id, "token": key}, 201)

        def do_GET(self):
            match = re.fullmatch(r"/v1/workers/([0-9a-f-]+)", self.path)
            worker_id = match[1] if match else None
            row = workers.get(worker_id)
            accepted = row is not None and self.bearer() == row[0]
            gets.append((worker_id, accepted))
            if not accepted:
                self.respond({}, 401)
                return
            self.respond({"id": worker_id, "name": row[1], "lastSeenMs": 10,
                          "workspaces": [], "grantRevision": 1 if row[2] == "mismatch" else 0,
                          "private": row[0], "location": str(root)})

        def wrong_method(self):
            unexpected.append(self.command)
            self.respond({}, 405)

        do_DELETE = wrong_method
        do_PUT = wrong_method

    class Server(ThreadingHTTPServer):
        def handle_error(self, *_):
            unexpected.append("fixture-server-error")

    with Server(("127.0.0.1", 0), Hub) as hub:
        thread = Thread(target=hub.serve_forever, kwargs={"poll_interval": .05}, daemon=True)
        thread.start()
        origin = f"http://127.0.0.1:{hub.server_port}"

        def token():
            return (home / "runtime/local-credential").read_text().strip()

        def receive(peer, kind, ident):
            data = peer.receive(kind, ident, timeout=12)
            secrets = [password, token(), str(root), *tokens, *(row[0] for row in workers.values())]
            assert not any(value in json.dumps(data) for value in secrets), "Hub data leaked"
            assert data["requestId"] == ident
            return data

        def status(peer, ident=None):
            ident = ident or str(uuid4())
            peer.send(REQUEST, requestId=ident)
            return ident, receive(peer, RESPONSE, ident)["status"]

        def review(peer):
            ident, view = status(peer)
            assert view == ABSENT
            return ident

        def send(peer, ident, grant, **fields):
            data = {"hubUrl": origin, "token": grant, "permissions": [], **fields}
            peer.send(CONNECT, requestId=ident, **data)

        def rejection(peer, ident, code):
            result = receive(peer, "rpc_error", ident)
            assert result["requestType"] == CONNECT and result["code"] == code, result
            assert result["error"]

        def reject(peer, ident, code, grant=None, **fields):
            send(peer, ident, tokens[0] if grant is None else grant, **fields)
            rejection(peer, ident, code)

        def save(data):
            draft = registration.with_suffix(".tmp")
            draft.write_text(json.dumps(data))
            draft.replace(registration)

        def recorded():
            row = json.loads(registration.read_text())
            assert row["origin"] == origin and row["workspaces"] == []
            return row

        def expected(worker):
            return {"state": "connected", "daemonId": worker, "hubOrigin": origin,
                    "permissions": [], "connectedAt": None, "lastError": None}

        def verify(peer, expected_worker):
            row = recorded()
            assert row["version"] == 1 and row["id"] == expected_worker
            assert row["grantRevision"] == 0 and "pendingWorkspaces" not in row
            key, label, _ = workers[expected_worker]
            assert row["token"] == key and row["name"] == label
            assert registration.stat().st_mode & 0o077 == 0
            assert status(peer)[1] == expected(expected_worker)
            result = subprocess.run(
                [binary, "--home", home, "--json", "hub", "status"], env=env, cwd=root,
                capture_output=True, check=True, timeout=15,
            )
            assert not any(s.encode() in result.stdout + result.stderr for s in (key, *tokens))
            (listed,) = json.loads(result.stdout)
            assert listed["state"] == "registered" and listed["daemonId"] == expected_worker
            assert listed["hub"] == origin and listed["grantRevision"] == 0
            assert listed["permissions"] == "" and listed["workspaces"] == []

        try:
            with FixtureHost(binary, home, env) as daemon:
                listen = daemon.start()["listen"]
                with Wire(listen, token(), str(uuid4())) as owner, Wire(listen, token(), str(uuid4())) as other, \
                        PasswordWire(listen, password) as visitor:
                    assert owner.server_info["features"].get(FEATURE) is True
                    reject(visitor, str(uuid4()), "forbidden")
                    reject(owner, str(uuid4()), "hub_status_required")
                    stale, ident = review(owner), review(owner)
                    reject(other, ident, "hub_status_required")
                    reject(owner, stale, "hub_status_required")
                    reject(owner, ident, "invalid_request", grant="not-hex")
                    reject(owner, ident, "invalid_request", hubUrl=origin + "/private")
                    reject(owner, ident, "unsupported", permissions=["hub.execute"])
                    assert not posts and not registration.exists()

                    replacement = {"version": 1, "origin": origin, "name": "other-fixture", "workspaces": []}
                    ident = review(owner)
                    save(replacement)
                    reject(owner, ident, "hub_status_required")
                    assert not posts and recorded() == replacement
                    registration.unlink()

                    for index, action in enumerate(("lost", "mismatch")):
                        mode = action
                        ident = review(owner)
                        reject(owner, ident, UNKNOWN, grant=tokens[index])
                        draft = recorded()
                        assert set(draft) == {"version", "origin", "name", "workspaces"}
                        assert re.fullmatch(r"daemon-[0-9a-f]{32}", draft["name"])
                        reject(owner, ident, "hub_status_required", grant=tokens[index])
                        waiting = status(owner)[1]
                        assert waiting["state"] == "reconnecting" and not waiting["permissions"]
                        assert len(posts) == index + 1
                        registration.unlink()

                    mode = "hold"
                    entered.clear()
                    ident = review(owner)
                    send(owner, ident, tokens[2])
                    try:
                        assert entered.wait(4), "Enrollment never reached Hub"
                        save(replacement)
                    finally:
                        release.set()
                    rejection(owner, ident, UNKNOWN)
                    assert recorded() == replacement
                    assert len(posts) == 3
                    registration.unlink()

                    mode = "normal"
                    ident = review(owner)
                    send(owner, ident, tokens[3])
                    answer = receive(owner, CONNECTED, ident)
                    enrolled = answer["status"]["daemonId"]
                    assert answer["status"] == expected(enrolled)
                    assert gets[-1] == (enrolled, True), "Registration was not remotely verified"
                    reject(owner, ident, "hub_status_required", grant=tokens[3])
                    verify(owner, enrolled)

                if sdk:
                    registration.unlink()
                    node = shutil.which("node")
                    assert node, "Frozen SDK qualification requires Node"
                    subprocess.run([node, Path(__file__).with_name("hub_enrollment_codec.mjs"), *sdk,
                                    listen, origin, registration],
                                   env=env | {"HUB_ENROLLMENT_CREDENTIAL": token(),
                                              "HUB_ENROLLMENT_TOKENS": json.dumps(tokens[4:])},
                                   cwd=root, check=True, timeout=180)
                    enrolled = recorded()["id"]

                listen = daemon.restart()["listen"]
                with Wire(listen, token(), str(uuid4())) as owner:
                    verify(owner, enrolled)
            assert not unexpected and all(accepted for _, accepted in gets)
            assert posts == [True] * (6 if sdk else 4)
            assert len(used) == len(posts) == len(workers)
        finally:
            release.set()
            hub.shutdown()
            thread.join(timeout=5)
    print("PASS: same-socket presence enrollment, verification, restart, and no mutating retry")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="hub-enrollment-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(),
                 [path.resolve(strict=True) for path in args.sdk] if args.sdk else None)
