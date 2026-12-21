#!/usr/bin/env python3
"""Verify a reviewed workspace grant through a real disposable Hub and daemon."""
import http.client
from http.server import BaseHTTPRequestHandler
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
from threading import Event
import time
from uuid import uuid4

from daemon_password_journey import PasswordWire
from hub_connection_journey import MINT, hub_server, redirect_server
from hub_login_journey import ORGANIZATION, check_no_secrets, request
from hub_status_journey import REQUEST, RESPONSE
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

UPDATE = "hub.management.daemon.permissions.update.request"
UPDATED = "hub.management.daemon.permissions.update.response"
FEATURE = "pilsnerHubGrantWorkspacesAfterStatus"
SCOPE = "hub.execute"


def exercise(binary, root, *, delayed=False):
    home = root / "home"
    home.mkdir(mode=0o700)
    registration = home / "hub-worker.json"
    password = "grant-fixture-" + uuid4().hex
    pw_file = home / "fixture-password"
    pw_file.write_text(password)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(pw_file),
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("codex", "claude", "copilot", "omp", "opencode", "pi")},
    }))
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8"}
    deadline = time.monotonic() + 180
    bootstrap = secrets.token_hex(32)
    credentials = [bootstrap, password]
    bad_grant = secrets.token_hex(32)
    credentials.append(bad_grant)
    audited = []
    http_methods = []
    accepted_put, release_reply = Event(), Event()

    def call(program, *args, ok=True):
        result = subprocess.run([program, *args], cwd=root, env=env, capture_output=True, timeout=20)
        check_no_secrets(result.stdout + result.stderr, credentials)
        assert (result.returncode == 0) is ok, "Unexpected fixture command outcome"
        return result.stdout

    def cli(*args):
        return json.loads(call(binary, "--home", home, "--json", *args))

    with hub_server(binary.with_name("pilsner-hub"), root, env, credentials, deadline,
                    root / "hub.sqlite", bootstrap) as (upstream, address):
        request(upstream, "/v1/organizations", bootstrap,
                {"id": ORGANIZATION, "title": "Workspace grant fixture"}, deadline, expected=201)
        supplier = request(upstream, f"/v1/organizations/{ORGANIZATION}/keys", bootstrap,
                           {"scopes": ["daemons:enroll"]}, deadline, expected=201)["token"]
        credentials.append(supplier)

        def mint():
            token = request(upstream, MINT, supplier, {}, deadline, expected=201)["token"]
            assert isinstance(token, str) and len(token) == 64
            credentials.append(token)
            return token

        worker = request(upstream, "/v1/workers/enroll", mint(),
                         {"name": "workspace-grant-fixture", "workspaces": []}, deadline, expected=201)
        worker_id, worker_token = worker["id"], worker["token"]
        credentials.append(worker_token)
        worker_path = f"/v1/workers/{worker_id}"

        class Proxy(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def forward(self):
                http_methods.append(self.command)
                data = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                auth = self.headers.get("Authorization")
                headers = {"Authorization": auth or ""}
                if data:
                    headers["Content-Type"] = self.headers["Content-Type"]
                if self.command == "PUT":
                    body = json.loads(data)
                    supplied = body.pop("enrollmentToken", None)
                    audited.append((self.path == worker_path + "/permissions",
                                    auth == "Bearer " + worker_token, body, supplied))
                client = http.client.HTTPConnection(address, timeout=5)
                try:
                    client.request(self.command, self.path, body=data or None, headers=headers)
                    response = client.getresponse()
                    content = response.read()
                    if delayed and self.command == "PUT" and response.status == 200:
                        accepted_put.set()
                        if not release_reply.wait(8):
                            return
                    self.send_response(response.status)
                    self.send_header("Content-Length", str(len(content)))
                    self.end_headers()
                    try:
                        self.wfile.write(content)
                    except (BrokenPipeError, ConnectionResetError):
                        pass
                finally:
                    client.close()

            do_GET = forward
            do_PUT = forward
            do_POST = forward
            do_DELETE = forward

        def remote():
            conn = http.client.HTTPConnection(address, timeout=5)
            try:
                conn.request("GET", worker_path, headers={"Authorization": "Bearer " + worker_token})
                reply = conn.getresponse()
                assert reply.status == 200
                return json.loads(reply.read())
            finally:
                conn.close()

        with redirect_server(Proxy) as origin:
            base = {"version": 1, "origin": origin, "id": worker_id, "name": "workspace-grant-fixture",
                    "token": worker_token, "workspaces": [], "grantRevision": 0}
            registration.write_text(json.dumps(base))

            def expected(granted):
                return {"state": "connected", "daemonId": worker_id, "hubOrigin": origin,
                        "permissions": [SCOPE] if granted else [], "connectedAt": None, "lastError": None}

            def receive(peer, frame, ident):
                body = peer.receive(frame, ident, timeout=12)
                check_no_secrets(json.dumps(body).encode(), credentials)
                assert body["requestId"] == ident
                return body

            def status(peer, *, granted=False, ident=None):
                ident = ident or str(uuid4())
                peer.send(REQUEST, requestId=ident)
                answer = receive(peer, RESPONSE, ident)
                assert answer == {"requestId": ident, "status": expected(granted)}
                return ident

            def select(ids, token):
                return {"grant": [SCOPE], "revoke": [],
                        "pilsnerWorkspaceGrant": {"workspaceIds": ids, "enrollmentToken": token}}

            def rejection(peer, ident, code):
                answer = receive(peer, "rpc_error", ident)
                assert (answer["requestType"], answer["code"]) == (UPDATE, code), answer
                assert answer["error"]

            def deny(peer, ident, code, payload):
                peer.send(UPDATE, requestId=ident, **payload)
                rejection(peer, ident, code)

            def connector_args():
                return (binary.with_name("pilsner-hub-connector"), "--saved", "--pilsner-home", home,
                        "--state", root / "connector-state", "--once")

            with FixtureHost(binary, home, env) as host:
                listen = host.start()["listen"]

                def connect(listen):
                    local = (home / "runtime/local-credential").read_text().strip()
                    credentials.append(local)
                    return Wire(listen, local, str(uuid4()))

                ids = []
                for name in ("one", "two", "unrelated", "archived"):
                    path = root / name
                    path.mkdir()
                    ids.append(cli("workspace", "create", path)["id"])
                first, second, unrelated, archived = ids
                cli("workspace", "archive", archived)
                grant = mint()
                ordered = sorted([first, second])
                payload = select(list(reversed(ordered)), grant)

                with connect(listen) as owner, connect(listen) as different, PasswordWire(listen, password) as visitor:
                    assert owner.server_info["features"].get(FEATURE) is True
                    if delayed:
                        reviewed = status(owner)
                        owner.send(UPDATE, requestId=reviewed, **payload)
                        try:
                            assert accepted_put.wait(5), "Hub did not accept the PUT before the archive"
                            pending = {**base, "pendingWorkspaces": ordered}
                            assert json.loads(registration.read_text()) == pending
                            archive = str(uuid4())
                            different.send("archive_workspace_request", requestId=archive, workspaceId=first)
                            result = receive(different, "archive_workspace_response", archive)
                            assert result["workspaceId"] == first and result["error"] is None
                            assert result["archivedAt"], "Selected workspace was not archived"
                            barrier = str(uuid4())
                            owner.send("ping", requestId=barrier)
                            owner.receive("pong", barrier, reject_unexpected=("rpc_error", UPDATED))
                        finally:
                            release_reply.set()
                        rejection(owner, reviewed, "hub_permissions_unconfirmed")

                        assert json.loads(registration.read_text()) == pending
                        verified = remote()
                        assert verified["workspaces"] == ordered and verified["grantRevision"] == 1
                        deny(owner, reviewed, "hub_status_required", payload)
                        fresh = str(uuid4())
                        owner.send(REQUEST, requestId=fresh)
                        received = receive(owner, RESPONSE, fresh)["status"]
                        assert received["state"] == "reconnecting" and received["permissions"] == []
                        deny(owner, fresh, "hub_workspace_unavailable", payload)

                        before = list(http_methods)
                        call(*connector_args(), ok=False)
                        args = [arg for workspace in ordered for arg in ("--allow-workspace", workspace)]
                        call(*connector_args(), "--allow-provider", "codex", *args, ok=False)
                        assert http_methods == before, "A paused connector contacted Hub"
                        assert set(http_methods) <= {"GET", "PUT"}, "Unexpected registration or dispatch request"
                        assert len(audited) == 1, "The paused grant was submitted again"
                        path_ok, auth_ok, body, provided = audited[0]
                        assert path_ok and auth_ok and provided == grant
                        assert body == {"expectedRevision": 0, "workspaces": ordered}
                        print("PASS: a concurrent workspace archive leaves the accepted remote grant paused locally")
                        return

                    deny(visitor, str(uuid4()), "forbidden", payload)
                    restricted = select(ordered, grant)
                    restricted["pilsnerWorkspaceGrant"]["futureReadOnly"] = True
                    deny(owner, status(owner), "invalid_request", restricted)
                    deny(owner, str(uuid4()), "hub_status_required", payload)
                    old = status(owner)
                    fresh = status(owner)
                    deny(owner, old, "hub_status_required", payload)
                    deny(different, fresh, "hub_status_required", payload)
                    deny(owner, fresh, "unsupported", {"grant": [SCOPE], "revoke": []})
                    for invalid in (
                        select([first, first], grant),
                        select([], grant),
                        select(["ws_" + uuid4().hex for _ in range(17)], grant),
                        select([first], "invalid-token"),
                        select("not-an-array", grant),
                    ):
                        deny(owner, fresh, "invalid_request", invalid)
                    for missing in ("ws_" + uuid4().hex, archived):
                        deny(owner, status(owner), "hub_workspace_unavailable", select([missing], grant))
                    assert not audited and json.loads(registration.read_text()) == base

                    deny(owner, status(owner), "hub_permissions_unconfirmed", select(ordered, bad_grant))
                    assert len(audited) == 1
                    assert remote()["workspaces"] == [] and remote()["grantRevision"] == 0
                    assert json.loads(registration.read_text()) == base

                    reviewed = status(owner)
                    owner.send(UPDATE, requestId=reviewed, **payload)
                    answer = receive(owner, UPDATED, reviewed)
                    assert answer == {"requestId": reviewed, "status": expected(True)}
                    deny(owner, reviewed, "hub_status_required", payload)
                    deny(owner, status(owner, granted=True), "hub_permissions_unconfirmed",
                         select([unrelated], mint()))
                    assert len(audited) == 2

                def persisted():
                    row = json.loads(registration.read_text())
                    assert row == {**base, "workspaces": ordered, "grantRevision": 1}
                    verified = remote()
                    assert verified["id"] == worker_id and verified["name"] == base["name"]
                    assert verified["workspaces"] == ordered and verified["grantRevision"] == 1
                    (listed,) = cli("hub", "status")
                    assert listed["state"] == "registered" and listed["daemonId"] == worker_id
                    assert listed["permissions"] == SCOPE and listed["workspaces"] == ordered

                persisted()
                listen = host.restart()["listen"]
                with connect(listen) as owner:
                    status(owner, granted=True)
                persisted()
                assert set(http_methods) <= {"GET", "PUT"}
                for entry, key in zip(audited, (bad_grant, grant), strict=True):
                    path_ok, auth_ok, body, provided = entry
                    assert path_ok and auth_ok and provided == key, "Incorrect grant request routing"
                    assert body == {"expectedRevision": 0, "workspaces": ordered}

                args = (*connector_args(), "--allow-provider", "codex")
                before = list(http_methods)
                call(*args, "--allow-workspace", unrelated, ok=False)
                assert http_methods == before, "Out-of-scope connector reached Hub"
                call(*args, *[arg for workspace in ordered for arg in ("--allow-workspace", workspace)])
                assert http_methods[-1] == "POST", "Approved worker did not poll the real Hub"
                assert len(audited) == 2
    print("PASS: reviewed exact Hub workspace grant, actual Hub revision, restart, and connector scope")


if __name__ == "__main__":
    os.umask(0o077)
    binary = Path(sys.argv[1]).resolve(strict=True)
    for delayed in (False, True):
        with tempfile.TemporaryDirectory(prefix="hub-workspace-grant-") as directory:
            exercise(binary, Path(directory).resolve(), delayed=delayed)
