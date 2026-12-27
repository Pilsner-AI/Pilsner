#!/usr/bin/env python3
"""Check Hub CLI trigger export against an isolated loopback Hub."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import secrets
import selectors
import subprocess
import sys
import tempfile
import time
from threading import Thread
import urllib.request

from hub_login_journey import publish_fixture_catalog


@contextmanager
def serve(handler):
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}"
        finally:
            server.shutdown()
            thread.join()


def request(origin, path, key, body, method="POST"):
    payload = body if isinstance(body, bytes) else json.dumps(body).encode()
    req = urllib.request.Request(origin + path, data=payload, method=method, headers={
        "Authorization": "Bearer " + key, "Content-Type": "application/json", "If-Match": "0",
    })
    with urllib.request.urlopen(req, timeout=15) as response:
        data = response.read()
        return json.loads(data) if data else None


def main(binary, root):
    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8"}
    home = root / "daemon"
    home.mkdir(mode=0o700)
    bootstrap = secrets.token_hex(32)
    with subprocess.Popen(
        [binary.with_name("pilsner-hub"), "--database", root / "hub.db", "--bind", "127.0.0.1:0"],
        env={**env, "PILSNER_HUB_BOOTSTRAP_TOKEN": bootstrap},
        stderr=subprocess.PIPE, text=True, cwd=root,
    ) as hub:
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(hub.stderr, selectors.EVENT_READ)
                assert selector.select(timeout=60), "Hub startup timed out"
                ready = hub.stderr.readline().strip()
            assert ready.startswith("Pilsner Hub listening on 127.0.0.1:"), "Hub failed to start"
            origin = "http://" + ready.split()[-1]
            prefix = "/v1/organizations/demo"
            request(origin, "/v1/organizations", bootstrap, {"id": "demo", "title": "Demo"})
            key = request(origin, prefix + "/keys", bootstrap, {"scopes": ["configure"]})["token"]
            worker = publish_fixture_catalog(origin, prefix, bootstrap, time.monotonic() + 30)

            def export(*args, url=origin, success=True, explicit=False):
                options = ["--hub", url, "--api-key", key] if explicit else []
                settings = {} if explicit else {"PILSNER_HUB_URL": url, "PILSNER_HUB_API_KEY": key}
                result = subprocess.run(
                    [binary, "--home", home, "--json", "hub", "export", *args, *options],
                    cwd=root, env={**env, **settings},
                    timeout=45, capture_output=True, text=True,
                )
                for credential in (key, bootstrap, worker):
                    assert credential not in result.stdout and credential not in result.stderr, "Credential exposed"
                assert (result.returncode == 0) == success, result.stderr
                assert not (home / "runtime/endpoint.json").exists()
                if success:
                    return json.loads(result.stdout)
                assert result.stderr.strip() or result.stdout.strip()

            expected = {}
            for index in range(51):
                name = f"fixture-{index:02}"
                enabled = "enabled: false\n" if index in (2, 49) else ""
                authored = (f"# Authored fixture {index}\nname: {name}\n{enabled}"
                            "on:\n  manual.run: {}\nrun:\n"
                            "  target: { workspace: fixture }\n  agent: { provider: fixture }\n"
                            f"  prompt: 'Export exact fixture {index}'\n\n").encode()
                request(origin, f"{prefix}/triggers/{name}", bootstrap, authored, "PUT")
                expected[name + ".yml"] = authored

            def files(directory):
                return {path.name: path.read_bytes() for path in directory.iterdir()}

            directory = root / ".paseo/triggers"
            assert export() == {
                "origin": origin, "directory": str(directory), "exported": len(expected), "unchanged": 0,
            }
            assert files(directory) == expected

            target = root / "custom destination"
            target.mkdir()
            conflict = "fixture-49.yml"
            existing = {conflict: b"# Local changes\n"}
            (target / conflict).write_bytes(existing[conflict])
            export(target.name, success=False)
            assert files(target) == existing, "A later conflict allowed earlier writes"
            assert export(target.name, "--force", explicit=True) == {
                "origin": origin, "directory": str(target), "exported": len(expected), "unchanged": 0,
            }
            assert files(target) == expected
            assert export(target.name) == {
                "origin": origin, "directory": str(target), "exported": 0, "unchanged": len(expected),
            }

            calls = []

            class Destination(BaseHTTPRequestHandler):
                def log_message(self, *_):
                    pass

                def do_GET(self):
                    calls.append("unexpected forwarded request")
                    self.send_error(403)

            with serve(Destination) as foreign:
                class Source(Destination):
                    def do_GET(self):
                        if self.path.split("?", 1)[0] != "/api/v1/triggers":
                            self.send_error(404)
                            return
                        calls.append("initial request")
                        body = json.dumps({"triggers": [{
                            "id": "4705c693-0d25-42b3-9a4b-441fea38b7cb",
                            "name": "fixture-00", "enabled": True, "format": "single_run",
                            "yaml": expected["fixture-00.yml"].decode(),
                        }]}).encode()
                        self.send_response(200)
                        self.send_header("Content-Type", "application/json")
                        self.send_header("Link", f'<{foreign}/api/v1/triggers?after=fixture-00>; rel="next"')
                        self.end_headers()
                        self.wfile.write(body)

                refused = root / "refused"
                refused.mkdir()
                with serve(Source) as fake:
                    export(refused.name, url=fake, success=False)
                assert calls == ["initial request"]
                assert files(refused) == {}, "Failed pagination left a partial export"
        finally:
            if hub.poll() is None:
                hub.terminate()
                try:
                    hub.wait(timeout=20)
                except subprocess.TimeoutExpired:
                    hub.kill()
                    hub.wait(timeout=10)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-hub-export-") as temp:
        main(Path(sys.argv[1]).resolve(), Path(temp).resolve())
    print("PASS: Hub CLI export pagination, disabled entries, conflict preflight, and credential isolation")
