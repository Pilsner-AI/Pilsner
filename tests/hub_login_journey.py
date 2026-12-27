#!/usr/bin/env python3
"""Exercise browser-approved CLI login against disposable first-party Hubs."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import secrets
import selectors
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request


ORGANIZATION = "demo"
DECISION_PATH = "/api/v1/cli-authorizations/decision"
PROMPT = r"Open {origin}/cli-login\?code=([A-Z2-7]{{4}}-[A-Z2-7]{{4}}-[A-Z2-7]{{5}}) to approve CLI login \(code: \1\)"


def remaining(deadline, limit):
    available = deadline - time.monotonic()
    assert available > 0, "Hub login journey exceeded its time budget"
    return min(available, limit)


def json_payload(data):
    try:
        return json.loads(data)
    except (UnicodeError, ValueError):
        raise AssertionError("Expected JSON from the Hub or CLI") from None


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *_):
        return None


def request(origin, path, key, body, deadline, expected=200):
    req = urllib.request.Request(
        origin + path,
        method="POST",
        data=json.dumps(body).encode(),
        headers={"Authorization": "Bearer " + key, "Content-Type": "application/json"},
    )
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
    try:
        with opener.open(req, timeout=remaining(deadline, 5)) as response:
            assert response.status == expected, "Unexpected successful Hub status"
            data = response.read()
            return json_payload(data) if data else None
    except urllib.error.HTTPError as exc:
        status = exc.code
        exc.close()
        assert status == expected, f"Unexpected Hub HTTP status: {status}"
        return None


def check_no_secrets(output, credentials):
    for secret in credentials:
        assert secret.encode() not in output, "Credential exposed in subprocess output"


def publish_fixture_catalog(origin, org, bootstrap, deadline):
    """An isolated worker for CLI fixtures which install, but never execute, triggers."""
    worker = request(origin, org + "/workers", bootstrap, {
        "name": "catalog-fixture", "workspaces": ["fixture"],
    }, deadline, expected=201)
    request(origin, "/v1/workers/" + worker["id"] + "/launch-catalog", worker["token"], [
        {"workspace": "fixture", "providers": [{"id": "fixture", "models": {}, "modes": []}]},
    ], deadline, expected=204)
    return worker["token"]


def await_stderr_line(process, deadline, *, stdout_must_be_empty=False, timeout=12):
    with selectors.DefaultSelector() as selector:
        selector.register(process.stderr, selectors.EVENT_READ)
        if stdout_must_be_empty:
            selector.register(process.stdout, selectors.EVENT_READ)
        line = bytearray()
        wait_until = time.monotonic() + remaining(deadline, timeout)
        while not line.endswith(b"\n"):
            events = selector.select(remaining(wait_until, timeout))
            assert events, "Timed out waiting for subprocess startup text"
            for selection, _ in events:
                assert selection.fileobj == process.stderr, "Unexpected stdout before login outcome"
                chunk = os.read(process.stderr.fileno(), 1)
                assert chunk, "Subprocess exited before printing startup text"
                line.extend(chunk)
            assert len(line) < 4096, "Unexpectedly long startup line"
        if stdout_must_be_empty:
            assert process.poll() is None, "CLI completed before approval"
            assert not any(key.fileobj == process.stdout for key, _ in selector.select(0)), (
                "CLI wrote stdout before approval"
            )
    return bytes(line)


def await_hub_address(process, deadline, credentials):
    # Fresh database migrations run before the listener announces its address.
    ready = await_stderr_line(process, deadline, timeout=60)
    check_no_secrets(ready, credentials)
    match = re.fullmatch(rb"Pilsner Hub listening on (127\.0\.0\.1:[0-9]+)", ready.strip())
    assert match, "Hub did not announce a loopback address"
    return match[1].decode("ascii")


@contextmanager
def child(args, root, env, credentials):
    with subprocess.Popen(
        args, cwd=root, env={"TOKIO_WORKER_THREADS": "2", **env}, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    ) as process:
        try:
            yield process
        finally:
            if process.poll() is None:
                process.terminate()
            try:
                out, err = process.communicate(timeout=2)
            except subprocess.TimeoutExpired:
                process.kill()
                # Killing is asynchronous. Bound reaping separately from the
                # graceful exit window, while still capturing both pipes.
                out, err = process.communicate(timeout=15)
            check_no_secrets(out + err, credentials)


@contextmanager
def start_hub(binary, root, env, credentials, deadline, name):
    bootstrap = secrets.token_hex(32)
    credentials.append(bootstrap)
    database = root / f"{name}.db"
    with child(
        [binary.with_name("pilsner-hub"), "--database", database,
         "--bind", "127.0.0.1:0"],
        root, {**env, "PILSNER_HUB_BOOTSTRAP_TOKEN": bootstrap}, credentials,
    ) as hub:
        origin = "http://" + await_hub_address(hub, deadline, credentials)
        request(origin, "/v1/organizations", bootstrap,
                {"id": ORGANIZATION, "title": "Fixture organization"}, deadline, expected=201)
        request(origin, "/v1/organizations", bootstrap,
                {"id": "other", "title": "Unrelated fixture organization"}, deadline, expected=201)
        approval = request(origin, f"/v1/organizations/{ORGANIZATION}/keys", bootstrap,
                           {"scopes": ["cli:authorize", "projects:read"]}, deadline, expected=201)["token"]
        assert isinstance(approval, str) and approval, "Hub returned no approval credential"
        credentials.append(approval)
        yield origin, approval, database


def login_state(database):
    # The fixture owns this database. Report timing and state only, never codes or keys.
    try:
        with sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True, timeout=0.2) as db:
            row = db.execute(
                "SELECT state, interval_s, next_poll_ms FROM cli_authorizations ORDER BY rowid DESC LIMIT 1"
            ).fetchone()
    except sqlite3.Error:
        return "Hub polling state unavailable"
    if row is None:
        return "No Hub login challenge found"
    state, interval, next_poll = row
    remaining_ms = next_poll - time.time_ns() // 1_000_000
    return f"Hub state={state}, interval={interval}s, next poll in {remaining_ms}ms"


def main(binary, root):
    deadline = time.monotonic() + 80
    credentials = []
    home = root / "client"
    home.mkdir(mode=0o700)
    store = home / "hub-credentials.json"
    env = {
        "HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
    }
    base = [binary, "--home", home, "--json", "hub"]

    def check_no_daemon():
        assert not (home / "runtime/endpoint.json").exists(), "Hub CLI unexpectedly needed a daemon"

    def cli(*args, success=True):
        result = subprocess.run(
            [*base, *args], cwd=root, env=env, stdin=subprocess.DEVNULL,
            capture_output=True, timeout=remaining(deadline, 10),
        )
        check_no_secrets(result.stdout + result.stderr, credentials)
        check_no_daemon()
        assert (result.returncode == 0) == success, f"Unexpected outcome for hub {args[0]}"
        if success:
            return json_payload(result.stdout)
        assert result.stderr.strip() or result.stdout.strip(), "Missing Hub CLI failure diagnostic"

    def login(origin, key, database, decision="approve", *, refusals=False):
        with child([*base, "login", origin], root, env, credentials) as process:
            prompt = await_stderr_line(process, deadline, stdout_must_be_empty=True)
            check_no_secrets(prompt, credentials)
            pattern = PROMPT.format(origin=re.escape(origin)).encode("ascii")
            match = re.fullmatch(pattern, prompt.strip())
            assert match, "CLI did not print the expected browser approval prompt"
            user_code = match[1].decode("ascii")
            body = {"userCode": user_code, "organizationId": ORGANIZATION,
                    "decision": decision, "scopes": ["projects:read"] if decision == "approve" else []}
            if refusals:
                request(origin, DECISION_PATH, key,
                        {**body, "organizationId": "other"}, deadline, expected=403)
                request(origin, DECISION_PATH, key,
                        {**body, "scopes": ["projects:read", "dispatch"]}, deadline, expected=403)
                assert process.poll() is None, "A rejected approval completed the login"
                with selectors.DefaultSelector() as selector:
                    selector.register(process.stdout, selectors.EVENT_READ)
                    assert not selector.select(0), "CLI wrote stdout after a rejected approval"
            outcome = request(origin, DECISION_PATH, key, body, deadline)
            assert outcome == {"status": "approved" if decision == "approve" else "denied"}
            try:
                out, err = process.communicate(timeout=remaining(deadline, 20))
            except subprocess.TimeoutExpired as exc:
                raise AssertionError(
                    f"CLI did not finish after the {outcome['status']} decision within {exc.timeout:.1f}s; "
                    f"{login_state(database)}, credential file exists={store.exists()}"
                ) from None
            check_no_secrets(out + err, credentials)
            check_no_daemon()
            if decision == "approve":
                assert process.returncode == 0, "Approved CLI login failed"
                assert json_payload(out) == {"origin": origin, "status": "logged_in"}
                if os.name == "posix":
                    saved = store.lstat()
                    assert stat.S_ISREG(saved.st_mode), "Credentials were not saved in a regular file"
                    assert saved.st_uid == os.getuid() and stat.S_IMODE(saved.st_mode) & 0o077 == 0, (
                        "Credential store is accessible to another user"
                    )
            else:
                assert process.returncode != 0, "Denied CLI login succeeded"
                assert b"denied" in (out + err).lower(), "Missing login denial diagnostic"

    with start_hub(binary, root, env, credentials, deadline, "first") as (first, first_key, first_db):
        cli("projects", success=False)
        login(first, first_key, first_db, "deny")
        assert not store.exists(), "Denied login stored credentials"
        cli("projects", success=False)
        login(first, first_key, first_db, refusals=True)
        first_projects = cli("projects")
        assert first_projects == {"origin": first, "projects": []}
        with start_hub(binary, root, env, credentials, deadline, "second") as (second, second_key, second_db):
            assert second != first, "Hub fixtures must use distinct origins"
            login(second, second_key, second_db)
            assert cli("projects") == {"origin": second, "projects": []}
            assert cli("logout") == {
                "origin": second, "status": "logged_out", "daemonDisconnected": False,
            }
            cli("projects", success=False)
            cli("projects", "--hub", second, success=False)
            assert cli("projects", "--hub", first) == first_projects
            cli("projects", success=False)
            check_no_daemon()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-hub-login-") as temp:
        main(Path(sys.argv[1]).resolve(strict=True), Path(temp).resolve())
    print("PASS: local Hub browser login, approval scope checks, denial, and active-origin logout")
