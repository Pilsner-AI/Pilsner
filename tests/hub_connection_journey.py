#!/usr/bin/env python3
"""Exercise first-party Hub worker registration and disconnect with real binaries."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import secrets
import stat
import subprocess
import sys
import tempfile
from threading import Thread
import time
import urllib.error
import urllib.request

from hub_login_journey import (
    DECISION_PATH,
    ORGANIZATION,
    PROMPT,
    NoRedirect,
    await_stderr_line,
    check_no_secrets,
    child,
    json_payload,
    remaining,
    request,
    start_hub,
)


MINT = "/api/v1/daemons/enrollment-tokens"
WORKSPACE = "ws_0123456789abcdef0123456789abcdef"


@contextmanager
def hub_server(binary, root, env, credentials, deadline, database, bootstrap, bind="127.0.0.1:0"):
    with child(
        [binary, "--database", database, "--bind", bind],
        root, {**env, "PILSNER_HUB_BOOTSTRAP_TOKEN": bootstrap}, credentials,
    ) as process:
        ready = await_stderr_line(process, deadline, timeout=60)
        check_no_secrets(ready, credentials)
        match = re.fullmatch(rb"Pilsner Hub listening on (127\.0\.0\.1:[0-9]+)", ready.strip())
        assert match, "Hub did not announce a loopback address"
        address = match[1].decode("ascii")
        yield "http://" + address, address


@contextmanager
def redirect_server(handler):
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        thread = Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}"
        finally:
            server.shutdown()
            thread.join(timeout=2)


def worker_status(origin, worker_id, token, deadline, expected):
    req = urllib.request.Request(
        f"{origin}/v1/workers/{worker_id}", headers={"Authorization": f"Bearer {token}"},
    )
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
    try:
        with opener.open(req, timeout=remaining(deadline, 5)) as response:
            status = response.status
    except urllib.error.HTTPError as error:
        status = error.code
        error.close()
    assert status == expected, f"Unexpected HTTP worker status: {status}"


def main(binary, root):
    deadline = time.monotonic() + 200
    hub = binary.with_name("pilsner-hub")
    connector = binary.with_name("pilsner-hub-connector")
    assert hub.is_file() and connector.is_file(), "Missing sibling Hub/connector binaries"
    home = root / "host"
    home.mkdir(mode=0o700)
    registration = home / "hub-worker.json"
    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2"}
    bootstrap = secrets.token_hex(32)
    credentials = [bootstrap]
    database = root / "hub.sqlite"
    base = [binary, "--home", home, "--json", "hub"]

    def no_daemon():
        assert not (home / "runtime/endpoint.json").exists(), "Registration started a local daemon"

    def run(args, label, *, enrollment_key=None, success=True):
        settings = env if enrollment_key is None else {**env, "PILSNER_HUB_API_KEY": enrollment_key}
        # Connect mints, enrolls and verifies with three separate 30-second
        # HTTP deadlines. Give the CLI time to report an uncertain outcome.
        limit = 95 if label == "hub connect" else 40
        result = subprocess.run(
            args, cwd=root, env=settings, stdin=subprocess.DEVNULL,
            capture_output=True, timeout=remaining(deadline, limit),
        )
        check_no_secrets(result.stdout + result.stderr, credentials)
        assert (result.returncode == 0) == success, f"Unexpected outcome for {label}"
        no_daemon()
        return result

    def cli(*args, enrollment_key=None, success=True):
        result = run([*base, *args], f"hub {args[0]}", enrollment_key=enrollment_key, success=success)
        return json_payload(result.stdout) if success else None

    def connection_row(*args, **kwargs):
        rows = cli(*args, **kwargs)
        assert isinstance(rows, list) and len(rows) == 1, "Expected one connection row"
        row = rows[0]
        assert isinstance(row["permissions"], str), "Expected a permission summary"
        return row

    def saved():
        metadata = registration.lstat()
        assert stat.S_ISREG(metadata.st_mode), "Registration is not a regular file"
        if os.name == "posix":
            assert metadata.st_uid == os.getuid() and stat.S_IMODE(metadata.st_mode) == 0o600, (
                "Registration permissions are not private"
            )
        entry = json_payload(registration.read_bytes())
        token = entry["token"]
        assert isinstance(token, str) and token, "Registration has no worker token"
        credentials.append(token)
        return token

    def connect(origin, name, enrollment_key):
        result = run([*base, "connect", origin, "--name", name], "hub connect",
                     enrollment_key=enrollment_key)
        token = saved()
        check_no_secrets(result.stdout + result.stderr, credentials)
        rows = json_payload(result.stdout)
        assert isinstance(rows, list) and len(rows) == 1
        row = rows[0]
        assert row["state"] == "registered" and row["hub"] == origin
        assert isinstance(row["daemonId"], str) and row["daemonId"]
        assert isinstance(row["permissions"], str) and "hub.execute" not in row["permissions"]
        status = connection_row("status")
        assert status["state"] == "registered" and status["daemonId"] == row["daemonId"]
        assert status["hub"] == origin and status["permissions"] == row["permissions"]
        worker_status(origin, row["daemonId"], token, deadline, 200)
        return row["daemonId"], token

    def login(origin, approval):
        with child([*base, "login", origin], root, env, credentials) as process:
            prompt = await_stderr_line(process, deadline, stdout_must_be_empty=True)
            check_no_secrets(prompt, credentials)
            match = re.fullmatch(PROMPT.format(origin=re.escape(origin)).encode("ascii"), prompt.strip())
            assert match, "CLI did not announce its browser approval prompt"
            decision = request(origin, DECISION_PATH, approval, {
                "userCode": match[1].decode("ascii"), "organizationId": ORGANIZATION,
                "decision": "approve", "scopes": ["projects:read"],
            }, deadline)
            assert decision == {"status": "approved"}
            out, err = process.communicate(timeout=remaining(deadline, 20))
            check_no_secrets(out + err, credentials)
            assert process.returncode == 0, "Browser login failed"
            assert json_payload(out) == {"origin": origin, "status": "logged_in"}
            assert not err.strip(), "Unexpected output after browser approval"

    saved_connector = [connector, "--saved", "--pilsner-home", home,
                       "--state", root / "connector-state"]

    def poll(*args, success=True):
        run([*saved_connector, "--once", *args], "saved connector poll", success=success)

    def permissions(origin, worker_id, token, supplier, unrelated):
        assert cli("permissions", "list") == []
        local_grant = ("--allow-workspace", WORKSPACE)
        grant = ("permissions", "grant", "hub.execute")
        cli(*grant, enrollment_key=supplier, success=False)
        cli(*grant, *local_grant, enrollment_key=unrelated, success=False)
        assert cli("permissions", "list") == []
        assert saved() == token
        granted = connection_row(*grant, *local_grant, enrollment_key=supplier)
        assert granted["state"] == "registered" and granted["hub"] == origin
        assert granted["daemonId"] == worker_id and granted["grantRevision"] == 1
        assert "hub.execute" in granted["permissions"]
        rows = cli("permissions", "list")
        assert isinstance(rows, list) and len(rows) == 1
        assert rows[0]["permission"] == "hub.execute" and rows[0]["description"].strip()
        assert saved() == token

        args = (*local_grant, "--allow-provider", "codex")
        poll(success=False)
        poll(*local_grant, success=False)
        poll(*args, "--hub", origin, success=False)
        poll("--allow-workspace", "ws_unrelated", "--allow-provider", "codex", success=False)
        poll(*args)

        previous = connection_row("status")["lastSeenMs"]
        assert isinstance(previous, int), "The grant-matched connector did not poll"
        with child([*saved_connector, *args], root, env, credentials) as stale:
            while True:
                assert stale.poll() is None, "Connector exited before revocation"
                seen = connection_row("status")["lastSeenMs"]
                if isinstance(seen, int) and seen > previous:
                    break
                time.sleep(min(0.05, remaining(deadline, 5)))
            revoked = connection_row("permissions", "revoke", "hub.execute")
            assert revoked["state"] == "registered" and revoked["hub"] == origin
            assert revoked["daemonId"] == worker_id and revoked["grantRevision"] == 2
            assert "hub.execute" not in revoked["permissions"]
            out, err = stale.communicate(timeout=remaining(deadline, 10))
            check_no_secrets(out + err, credentials)
            assert stale.returncode is not None, "Stale connector did not stop"
        assert cli("permissions", "list") == []
        assert saved() == token
        poll(*args, success=False)
        poll()

    def reject_redirect(enrollment_key):
        source_requests = []
        destination_requests = []

        class Destination(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def reject(self):
                destination_requests.append(True)
                self.send_error(403)

            do_POST = reject
            do_GET = reject

        with redirect_server(Destination) as target:
            class Source(Destination):
                def do_POST(self):
                    source_requests.append(
                        self.path == MINT
                        and self.headers.get("Authorization") == f"Bearer {enrollment_key}"
                    )
                    self.send_response(307)
                    self.send_header("Location", target + MINT)
                    self.send_header("Content-Length", "0")
                    self.end_headers()

            with redirect_server(Source) as source:
                cli("connect", source, "--name", "redirected", enrollment_key=enrollment_key,
                    success=False)
        assert source_requests == [True], "Redirect fixture did not exercise the enrolled-key request"
        assert not destination_requests, "Hub connect followed a cross-origin redirect"
        assert not registration.exists(), "Redirected registration left local credentials"

    def interrupted_enrollment(enrollment_key):
        # A lost acknowledgement must not trigger a second worker creation.
        calls = []
        temporary = secrets.token_hex(32)
        credentials.append(temporary)

        class Interrupted(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                calls.append(self.path)
                if self.path == MINT:
                    payload = json.dumps({"token": temporary, "expiresAt": "2099-01-02T00:00:00Z"}).encode()
                    self.send_response(201)
                    self.send_header("Content-Length", str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)
                    return
                self.rfile.read(int(self.headers.get("Content-Length", 0)))
                if self.headers.get("Authorization") != f"Bearer {temporary}":
                    self.send_error(401)
                    return
                self.close_connection = True

        with redirect_server(Interrupted) as origin:
            for _ in range(2):
                cli("connect", origin, "--name", "uncertain", enrollment_key=enrollment_key,
                    success=False)
                check_no_secrets(registration.read_bytes(), credentials)
                pending = connection_row("status")
                assert pending["state"] == "unknown" and pending["name"] == "uncertain"
                assert pending["daemonId"] is None and pending["warning"]
                poll(success=False)
            cli("disconnect", success=False)
            assert connection_row("disconnect", "--force")["warning"]
        assert calls == [MINT, "/v1/workers/enroll"]
        assert not registration.exists()

    def lost_revocation_reply():
        worker_id = "7311cb85-ffbd-42a5-8f08-a857570a9001"
        token = secrets.token_hex(32)
        credentials.append(token)
        path = f"/v1/workers/{worker_id}"
        changes = []

        class LoseReply(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                if self.path != path or self.headers.get("Authorization") != f"Bearer {token}":
                    self.send_error(401)
                    return
                body = json.dumps({
                    "id": worker_id, "name": "recover", "workspaces": [] if changes else [WORKSPACE],
                    "grantRevision": len(changes), "lastSeenMs": None,
                }).encode()
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_PUT(self):
                if self.path != path + "/permissions" or self.headers.get("Authorization") != f"Bearer {token}":
                    self.send_error(401)
                    return
                changes.append(json_payload(self.rfile.read(int(self.headers["Content-Length"]))))
                self.close_connection = True

        with redirect_server(LoseReply) as origin:
            with registration.open("x") as file:
                os.fchmod(file.fileno(), 0o600)
                json.dump({"id": worker_id, "origin": origin, "token": token, "name": "recover",
                           "workspaces": [WORKSPACE], "version": 1}, file)
            revoke = ("permissions", "revoke", "hub.execute")
            cli(*revoke, success=False)
            assert connection_row("status")["state"] == "unknown"
            poll("--allow-workspace", WORKSPACE, "--allow-provider", "codex", success=False)
            cli("permissions", "grant", "hub.execute", "--allow-workspace", WORKSPACE, success=False)
            recovered = connection_row(*revoke)
            assert recovered["grantRevision"] == 1 and recovered["permissions"] == ""
            assert changes == [{"expectedRevision": 0, "workspaces": []}]
            assert saved() == token
            assert connection_row("disconnect", "--force")["warning"]

    with hub_server(hub, root, env, credentials, deadline, database, bootstrap) as (origin, address):
        request(origin, "/v1/organizations", bootstrap,
                {"id": ORGANIZATION, "title": "Connection fixture"}, deadline, expected=201)
        supplier = request(origin, f"/v1/organizations/{ORGANIZATION}/keys", bootstrap,
                           {"scopes": ["daemons:enroll"]}, deadline, expected=201)["token"]
        approval = request(origin, f"/v1/organizations/{ORGANIZATION}/keys", bootstrap,
                           {"scopes": ["cli:authorize", "projects:read"]}, deadline, expected=201)["token"]
        foreign_org = "unrelated-fixture"
        request(origin, "/v1/organizations", bootstrap,
                {"id": foreign_org, "title": "Unrelated fixture"}, deadline, expected=201)
        unrelated = request(origin, f"/v1/organizations/{foreign_org}/keys", bootstrap,
                            {"scopes": ["daemons:enroll"]}, deadline, expected=201)["token"]
        credentials.extend([supplier, approval, unrelated])

        reject_redirect(supplier)
        interrupted_enrollment(supplier)
        lost_revocation_reply()
        cli("connect", origin, "--name", "remote", "--host", "127.0.0.1:1",
            enrollment_key=supplier, success=False)
        assert connection_row("status")["state"] == "disconnected"
        worker_id, worker_token = connect(origin, "identity-only", supplier)
        assert cli("logout", "--disconnect-daemon", "--force") == {
            "origin": None, "status": "not_logged_in", "daemonDisconnected": False,
        }
        with start_hub(binary, root, env, credentials, deadline, "different") as (other, other_key, _):
            login(other, other_key)
            assert cli("logout", "--disconnect-daemon", "--force") == {
                "origin": other, "status": "logged_out", "daemonDisconnected": False,
            }
        assert saved() == worker_token
        worker_status(origin, worker_id, worker_token, deadline, 200)
        cli("projects", success=False)
        cli("connect", origin, "--name", "conflicting", enrollment_key=supplier, success=False)
        assert connection_row("status")["daemonId"] == worker_id
        assert saved() == worker_token

        poll()
        poll("--allow-workspace", WORKSPACE, "--allow-provider", "codex", success=False)
        permissions(origin, worker_id, worker_token, supplier, unrelated)

        login(origin, approval)
        projects = cli("projects")
        assert projects["origin"] == origin
        assert connection_row("status")["daemonId"] == worker_id
        logout = cli("logout")
        assert logout == {"origin": origin, "status": "logged_out", "daemonDisconnected": False}
        cli("projects", success=False)
        assert saved() == worker_token
        worker_status(origin, worker_id, worker_token, deadline, 200)

        login(origin, approval)
        gone = connection_row("disconnect")
        assert gone["state"] == "disconnected" and gone["daemonId"] == worker_id
        assert not registration.exists(), "Ordinary disconnect kept local worker credentials"
        worker_status(origin, worker_id, worker_token, deadline, 401)
        assert cli("projects") == projects, "Disconnect removed browser login"
        combined_id, combined_token = connect(origin, "logout-online", supplier)
        cli("logout", "--force", success=False)
        assert saved() == combined_token and cli("projects") == projects
        assert cli("logout", "--disconnect-daemon") == {
            "origin": origin, "status": "logged_out", "daemonDisconnected": True,
        }
        worker_status(origin, combined_id, combined_token, deadline, 401)
        cli("projects", success=False)
        assert not registration.exists()
        login(origin, approval)
        cli("connect", origin, "--name", "identity-only", enrollment_key=supplier, success=False)
        assert not registration.exists(), "An explicit name conflict left a pending attempt"
        forced_id, forced_token = connect(origin, "force-offline", supplier)

    cli("disconnect", success=False)
    assert saved() == forced_token, "Failed remote disconnect removed the saved registration"
    login_file = home / "hub-credentials.json"
    before = login_file.read_bytes()
    cli("logout", "--disconnect-daemon", success=False)
    assert login_file.read_bytes() == before and saved() == forced_token
    gone = connection_row("disconnect", "--force")
    assert gone["state"] == "disconnected" and gone["daemonId"] == forced_id
    assert isinstance(gone["warning"], str) and gone["warning"].strip(), "Missing local-only warning"
    assert not registration.exists(), "Forced disconnect kept local worker credentials"
    assert connection_row("status")["state"] == "disconnected"
    poll(success=False)
    with hub_server(
        hub, root, env, credentials, deadline, database, bootstrap, bind=address,
    ) as (reopened, _):
        assert reopened == origin
        worker_status(reopened, forced_id, forced_token, deadline, 200)
        worker_status(reopened, worker_id, worker_token, deadline, 401)
        assert cli("projects") == projects, "Forced disconnect removed browser login"
        local_id, local_token = connect(reopened, "logout-local", supplier)
        local = cli("logout", "--disconnect-daemon", "--force")
        assert local["daemonDisconnected"] is True and local["warning"]
        assert not registration.exists()
        cli("projects", success=False)
        worker_status(reopened, local_id, local_token, deadline, 200)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-hub-connection-") as temp:
        main(Path(sys.argv[1]).resolve(strict=True), Path(temp).resolve())
    print("PASS: Hub worker registration, permission changes, stale polling, login isolation, and disconnect")
