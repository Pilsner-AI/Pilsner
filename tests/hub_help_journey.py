import contextlib
import http.server
import json
import os
import subprocess
import sys
import tempfile
import threading
from pathlib import Path


SECRET_A = "fixture-hub-key-a"
SECRET_B = "fixture-hub-key-b"
SECRET_C = "fixture-hub-key-saved"
assert SECRET_A != SECRET_B


@contextlib.contextmanager
def hub(status=200, body=None):
    seen = []
    payload = json.dumps(body if body is not None else {"projects": []}).encode()

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            seen.append((self.path, self.headers.get("Authorization")))
            self.send_response(status)
            self.send_header("Content-Type", "application/problem+json" if status != 200 else "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def log_message(self, *_args):
            pass

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}", seen
        finally:
            server.shutdown()
            thread.join()


def main(binary, home):
    env = {"HOME": str(home), "PATH": os.defpath, "LANG": "C.UTF-8"}

    def call(*args, settings=None):
        result = subprocess.run(
            [binary, "--home", home, *args], env={**env, **(settings or {})},
            stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=12,
        )
        assert not any(key in result.stdout + result.stderr for key in [SECRET_A, SECRET_B, SECRET_C])
        return result

    def failure(code, *args, settings=None):
        result = call("--json", "hub", *args, settings=settings)
        assert result.returncode != 0 and result.stdout == "", (args, result)
        error = json.loads(result.stderr)["error"]
        assert error["code"] == code, (args, error)
        assert error["name"] == "HubCommandError"
        assert isinstance(error["message"], str)
        assert set(error).issubset({"name", "code", "message", "details"}), error
        return error

    def projects(origin, *args, settings=None):
        result = call("--json", "hub", "projects", *args, settings=settings)
        assert result.returncode == 0 and result.stderr == "", result
        assert json.loads(result.stdout) == {"origin": origin, "projects": []}

    for command in [[], ["login"], ["connect"], ["projects"], ["deploy"], ["export"], ["run"]]:
        result = call("hub", *command, "--help", settings={"PILSNER_HUB_API_KEY": SECRET_A})
        assert result.returncode == 0 and result.stderr == "", (command, result)
        for text in [
            "Hub origin precedence", "PILSNER_HUB_URL", "active saved login",
            "There is no default Hub origin.", "Credential precedence",
            "PILSNER_HUB_API_KEY", "exact resolved origin", "--api-key",
        ]:
            assert text in result.stdout, (command, text, result.stdout)
    status = call("hub", "status", "--help")
    assert status.returncode == 0 and "Hub origin precedence" not in status.stdout
    failure("HUB_API_KEY_REQUIRED", "projects")
    failure("HUB_ORIGIN_REQUIRED", "login")
    failure("HUB_ORIGIN_REQUIRED", "projects", "--api-key", SECRET_A)
    failure("HUB_INIT_INTERACTIVE_REQUIRED", "init")
    failure("HUB_INVALID_ORIGIN", "projects", "--hub", f"https://user:{SECRET_A}@example.test")
    failure("HUB_INVALID_API_KEY", "projects", "--hub", "http://127.0.0.1:1", "--api-key", SECRET_A + " invalid")

    with hub() as (origin_a, seen_a), hub() as (origin_b, seen_b):
        settings = {"PILSNER_HUB_URL": origin_a, "PILSNER_HUB_API_KEY": SECRET_A}
        projects(origin_a, settings=settings)
        assert seen_a[-1] == ("/api/v1/projects", "Bearer " + SECRET_A)
        failure("HUB_API_KEY_ORIGIN_MISMATCH", "projects", "--hub", origin_b, settings=settings)
        assert seen_b == []
        projects(origin_b, "--hub", origin_b, "--api-key", SECRET_B, settings=settings)
        assert seen_b[-1] == ("/api/v1/projects", "Bearer " + SECRET_B)

        result = call("hub", "projects", settings=settings)
        assert result.returncode == 0 and "Listing Hub projects" in result.stderr
        assert "SLUG" in result.stdout
        result = call("hub", "projects", "-q", settings=settings)
        assert result.returncode == 0 and result.stderr == ""
        if os.name == "posix":
            store = home / "hub-credentials.json"
            store.touch(mode=0o600)
            store.write_text(json.dumps({
                "version": 1, "activeOrigin": origin_a,
                "credentials": [{"origin": origin_a, "credential": SECRET_C + "x" * 42}],
            }))
            projects(origin_a)
            assert seen_a[-1] == ("/api/v1/projects", "Bearer " + SECRET_C + "x" * 42)
            failure("HUB_API_KEY_REQUIRED", "projects", "--hub", origin_b)

    for status, code in [(404, "HUB_NOT_FOUND"), (422, "HUB_VALIDATION_FAILED")]:
        with hub(status, {
            "status": status, "title": SECRET_A, "detail": SECRET_A, "code": "synthetic_problem",
        }) as (origin, _seen):
            error = failure(code, "projects", "--hub", origin, "--api-key", SECRET_A)
            assert f"HTTP {status}" in error["message"]
            assert "synthetic_problem" not in json.dumps(error)
    with hub(200, {"invalid": SECRET_A}) as (origin, _seen):
        failure("HUB_INVALID_RESPONSE", "projects", "--hub", origin, "--api-key", SECRET_A)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-hub-help-") as temp:
        main(Path(sys.argv[1]).resolve(strict=True), Path(temp))
    print("PASS: real Hub help, authority precedence, progress streams, and safe errors")
