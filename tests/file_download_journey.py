#!/usr/bin/env python3
"""Verify workspace download tickets over a real loopback WebSocket and HTTP."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from http.client import HTTPConnection, HTTPException
import json
import os
from pathlib import Path
import subprocess
import tempfile
from threading import Barrier
from urllib.parse import unquote, urlencode
from uuid import uuid4

from daemon_password_journey import PasswordWire
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

ENDPOINT = "/api/files/download"
FILE = "caf\u00e9 report.bin"
BYTES = bytes(range(256)) * ((8 * 1024 * 1024) // 256) + b"last byte sequence"


def fetch(listen, token=None, *, origin=None):
    host, port = listen.split(":")
    assert host == "127.0.0.1"
    connection = HTTPConnection(host, int(port), timeout=15)
    try:
        suffix = "" if token is None else "?" + urlencode({"token": token})
        headers = {} if origin is None else {"Origin": origin}
        connection.request("GET", ENDPOINT + suffix, headers=headers)
        response = connection.getresponse()
        return response.status, dict((key.lower(), value) for key, value in response.getheaders()), response.read()
    except (HTTPException, OSError):
        raise AssertionError("Loopback download request failed") from None
    finally:
        connection.close()


def exercise(binary, root):
    home, workspace = root / "home", root / "workspace"
    for directory in (home, workspace):
        directory.mkdir(mode=0o700)
    downloads = workspace / "nested"
    downloads.mkdir()
    (downloads / FILE).write_bytes(BYTES)
    (workspace / "empty.txt").touch()
    (workspace / "changing.txt").write_bytes(b"first")
    (workspace / "replace.txt").write_bytes(b"first")
    (root / "outside.txt").write_text("synthetic private outside file", encoding="utf-8")
    (workspace / "link.txt").symlink_to(root / "outside.txt")
    (workspace / "outside-dir").symlink_to(root, target_is_directory=True)
    os.link(root / "outside.txt", workspace / "hard-link.txt")
    password_file = root / "fixture-password"
    first, second = uuid4().hex, uuid4().hex
    password_file.touch(mode=0o600)
    password_file.write_text(first, encoding="utf-8")
    config = home / "config.json"
    config.touch(mode=0o600)
    config.write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "passwordFile": str(password_file),
        "providers": {provider: {"disabled": True}
                      for provider in ("claude", "codex", "copilot", "opencode", "pi", "omp")},
    }), encoding="utf-8")
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1", "TOKIO_WORKER_THREADS": "2"}
    secrets = [first, second]

    def check_private(data):
        assert all(secret.encode("ascii") not in data for secret in secrets), "Output exposed a fixture credential"
        assert b"synthetic private outside file" not in data, "Output exposed an out-of-scope file"

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args],
                                env=env, cwd=workspace, capture_output=True, timeout=60)
        check_private(result.stdout + result.stderr)
        assert result.returncode == 0, f"CLI fixture operation failed: {args[0:2]}"
        return json.loads(result.stdout)

    def issue(wire, path, *, cwd=workspace, denied=False):
        request = str(uuid4())
        wire.send("file_download_token_request", cwd=str(cwd), path=path, requestId=request)
        try:
            reply = wire.receive("file_download_token_response", request, timeout=15)
        except (AssertionError, OSError):
            raise AssertionError("Did not receive the expected download token response") from None
        assert set(reply) == {"cwd", "path", "requestId", "token", "fileName", "size", "mimeType", "error"}
        assert (reply["cwd"], reply["path"], reply["requestId"]) == (str(cwd), path, request)
        token = reply.pop("token")
        check_private(json.dumps(reply).encode("ascii"))
        if denied:
            assert token is None and all(reply[key] is None for key in ("fileName", "size", "mimeType"))
            assert isinstance(reply["error"], str) and reply["error"].strip(), "Expected a sanitized refusal"
            return None
        assert isinstance(token, str) and token and token.isascii(), "Download bearer is missing"
        assert token not in secrets, "Download bearer was reused"
        secrets.append(token)
        assert token not in json.dumps(reply), "Download bearer appears outside its token field"
        assert reply["error"] is None and reply["fileName"] == Path(path).name
        return token, reply

    def expect_error(listen, code, token=None, *, origin=None, allowed_origin=None):
        status, headers, data = fetch(listen, token, origin=origin)
        output = data + repr(headers).encode("utf-8")
        check_private(output)
        assert token is None or token.encode("ascii") not in output, "Error echoed its download bearer"
        assert status == code, f"Expected download HTTP {code}; received {status}"
        assert headers.get("access-control-allow-origin") == allowed_origin
        assert headers.get("access-control-allow-credentials") == ("true" if allowed_origin else None)

    def expect_file(result, metadata, data):
        status, headers, body = result
        check_private(repr(headers).encode("utf-8"))
        assert status == 200 and body == data, "Download did not return the expected file"
        assert metadata["size"] == len(data) and int(headers["content-length"]) == len(data)
        assert metadata["mimeType"] == headers["content-type"]
        assert "no-store" in {value.strip() for value in headers["cache-control"].lower().split(",")}
        disposition = headers["content-disposition"]
        assert disposition.startswith('attachment; filename="')
        if metadata["fileName"].isascii():
            assert f'filename="{metadata["fileName"]}"' in disposition
        else:
            marker = "filename*=UTF-8''"
            assert marker in disposition and unquote(disposition.split(marker)[1]) == metadata["fileName"]

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        listen = endpoint["listen"]
        workspace_id = cli("workspace", "create", workspace)["id"]
        (workspace / ".git").mkdir()
        (workspace / ".git/fixture").touch()
        credential = (home / "runtime/local-credential").read_text().strip()
        secrets.append(credential)

        expect_error(listen, 400)
        expect_error(listen, 403, "invalid download ticket")
        expect_error(listen, 403, str(uuid4()))
        with Wire(listen, credential, "download-owner") as wire:
            token, metadata = issue(wire, f"nested/{FILE}")
            expect_file(fetch(listen, token), metadata, BYTES)
            expect_error(listen, 403, token)

            token, metadata = issue(wire, "empty.txt")
            expect_file(fetch(listen, token), metadata, b"")

            token, metadata = issue(wire, f"nested/{FILE}")
            barrier = Barrier(2, timeout=5)

            def redeem():
                barrier.wait()
                return fetch(listen, token)

            with ThreadPoolExecutor(max_workers=2) as pool:
                race = [pool.submit(redeem) for _ in range(2)]
                outcomes = sorted((future.result(timeout=20) for future in race), key=lambda row: row[0])
            assert [outcome[0] for outcome in outcomes] == [200, 403]
            expect_file(outcomes[0], metadata, BYTES)
            check_private(outcomes[1][2] + repr(outcomes[1][1]).encode("utf-8"))

            token, _ = issue(wire, "changing.txt")
            changing = workspace / "changing.txt"
            before = changing.stat()
            changing.write_bytes(b"later")
            os.utime(changing, ns=(before.st_atime_ns, before.st_mtime_ns + 2_000_000_000))
            expect_error(listen, 404, token)

            token, _ = issue(wire, "replace.txt")
            replace = workspace / "replace.txt"
            prior = replace.stat()
            alternate = workspace / "alternate.txt"
            alternate.write_bytes(b"later")
            os.utime(alternate, ns=(prior.st_atime_ns, prior.st_mtime_ns))
            alternate.replace(replace)
            expect_error(listen, 404, token)

            for path in ("../outside.txt", str(root / "outside.txt"), "link.txt", "outside-dir/outside.txt",
                         "hard-link.txt", ".git/fixture", "nested", "nonexistent.txt"):
                issue(wire, path, denied=True)
            issue(wire, "runtime/local-credential", cwd=home, denied=True)
            restart_token, _ = issue(wire, "empty.txt")

        browser_origin = "http://localhost:39001"
        with Wire(listen, credential, "download-browser", origin=browser_origin) as wire:
            token, _ = issue(wire, "empty.txt")
            expect_error(listen, 403, token, origin="http://localhost:39002")
            expect_error(listen, 403, token, origin=browser_origin)
            token, _ = issue(wire, "empty.txt")
            (workspace / "empty.txt").unlink()
            expect_error(listen, 404, token, origin=browser_origin, allowed_origin=browser_origin)
            expect_error(listen, 403, token, origin=browser_origin)
            (workspace / "empty.txt").touch()

        endpoint = daemon.restart()
        listen = endpoint["listen"]
        credential = (home / "runtime/local-credential").read_text().strip()
        secrets.append(credential)
        expect_error(listen, 403, restart_token)
        with PasswordWire(listen, first) as visitor:
            token, _ = issue(visitor, "empty.txt")
            password_file.write_text(second, encoding="utf-8")
            cli("daemon", "reload")
            visitor.expect_closed()
        expect_error(listen, 403, token)
        with PasswordWire(listen, second) as visitor:
            token, metadata = issue(visitor, "empty.txt")
            expect_file(fetch(listen, token), metadata, b"")
        with Wire(listen, credential, "download-archive-owner") as wire:
            archived_token, _ = issue(wire, "empty.txt")
            cli("workspace", "archive", workspace_id)
            assert cli("workspace", "inspect", workspace_id)["archived"]
            expect_error(listen, 403, archived_token)
            issue(wire, "empty.txt", denied=True)
    check_private(daemon.log.read_bytes())
    print("PASS: loopback downloads, single-use tickets, snapshot integrity, origin-bound errors, and revocation")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-download-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve())
