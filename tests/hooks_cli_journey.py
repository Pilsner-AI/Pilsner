#!/usr/bin/env python3
"""Check the hook CLI against a disposable terminal worker and loopback peers."""
import contextlib
import http.server
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import threading
import time
import uuid

from service_journey import eventually, stop_owned_worker


EVENTS = [
    ("CODEX", "UserPromptSubmit", "working", None),
    ("claude", "Notification", "idle", "needs_input"),
    ("codex", "PreToolUse", "working", None),
    ("codex", "PermissionRequest", "idle", "needs_input"),
    ("codex", "PostToolUse", "working", None),
    ("codex", "Stop", "idle", "finished"),
    ("opencode", "session.status.busy", "working", None),
    ("opencode", "permission.asked", "idle", "needs_input"),
    ("opencode", "session.status.retry", "working", None),
    ("opencode", "session.status.idle", "idle", "finished"),
    ("opencode", "permission.replied", "working", None),
    ("claude", "SessionEnd", "idle", "finished"),
    ("claude", "UserPromptSubmit", "working", None),
    ("claude", "StopFailure", "idle", "finished"),
    ("claude", "UserPromptSubmit", "working", None),
    ("claude", "Stop", "idle", "finished"),
]


def child(binary, signals):
    (signals / "ready").touch()
    for index, (agent, event, _, _) in enumerate(EVENTS):
        request = signals / f"{index}.request"
        eventually("hook request", request.exists, bool, timeout=25)
        payload = json.dumps({
            "notification_type": "idle_prompt",
            "message": "fixture private prompt text",
        }).encode()
        reply = subprocess.run([binary, "hooks", agent, event], input=payload,
                               capture_output=True, timeout=5)
        assert reply.returncode == 0 and not reply.stdout and not reply.stderr
        (signals / f"{index}.done").touch()
    eventually("finish synthetic terminal", (signals / "stop").exists, bool, timeout=25)


@contextlib.contextmanager
def receiver(callback):
    class Handler(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            body = self.rfile.read(int(self.headers["Content-Length"]))
            callback(self, body)

        def log_message(self, *_args):
            pass

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"127.0.0.1:{server.server_port}"
        finally:
            server.shutdown()
            thread.join()


def run(binary, root):
    home = root / "home"
    signals = root / "signals"
    home.mkdir(mode=0o700)
    signals.mkdir(mode=0o700)
    worker = home / "runtime/worker.json"
    endpoint = home / "runtime/endpoint.json"
    config = {"listen": "127.0.0.1:0", "providers": {
        name: {"disabled": True, "probe": False}
        for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")
    }}
    (home / "config.json").write_text(json.dumps(config))
    env = {
        "HOME": str(home), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
        "SHELL": "/bin/sh", "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1",
    }

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args], env=env,
                                cwd=root, capture_output=True, timeout=45)
        assert result.returncode == 0, (args, result.stderr)
        return json.loads(result.stdout)

    def hook(agent, event, bindings, payload=b""):
        result = subprocess.run([binary, "hooks", agent, event], env=env | bindings,
                                cwd=root, input=payload, capture_output=True, timeout=5)
        assert result.returncode == 0 and not result.stdout and not result.stderr

    posts = []

    def redirected(handler, body):
        posts.append(("destination", handler.path, body))
        handler.send_response(204)
        handler.end_headers()

    with receiver(redirected) as destination:
        def respond(handler, body):
            posts.append(("target", handler.path, json.loads(body)))
            handler.send_response(307)
            handler.send_header("Location", f"http://{destination}/api/terminal-activity")
            handler.end_headers()

        with receiver(respond) as address:
            callback = "/api/terminal-activity"
            bindings = {
                "PILSNER_TERMINAL_ID": str(uuid.uuid4()),
                "PILSNER_ACTIVITY_TOKEN": uuid.uuid4().hex,
                "PILSNER_TERMINAL_ACTIVITY_URL": f"http://{address}{callback}",
                "HTTP_PROXY": f"http://{destination}",
                "ALL_PROXY": f"http://{destination}",
            }
            elsewhere = {k.replace("PILSNER_", "PASEO_"): v for k, v in bindings.items()}
            hook("codex", "UserPromptSubmit", elsewhere)
            hook("not-a-provider", "UserPromptSubmit", bindings)
            hook("codex", "userpromptsubmit", bindings)
            hook("claude", "Notification", bindings, b"not-json")
            hook("claude", "Notification", bindings, b'{"notification_type":"permission_prompt"}')
            hook("claude", "Notification", bindings,
                 b'{"notification_type":"idle_prompt","other":"' + b"x" * 65536 + b'"}')
            for url in [
                f"http://{address}/elsewhere", f"http://{address}{callback}?q=1",
                f"http://{address}{callback}#part", f"http://user@{address}{callback}",
                f"http://localhost:{address.rsplit(':', 1)[1]}{callback}",
                "http://127.0.0.2:1234/api/terminal-activity",
            ]:
                hook("codex", "UserPromptSubmit", bindings | {"PILSNER_TERMINAL_ACTIVITY_URL": url})

            # A valid partial payload from a producer that keeps stdin open is not read indefinitely.
            with subprocess.Popen([binary, "hooks", "claude", "Notification"],
                                  env=env | bindings, cwd=root, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
                process.stdin.write(b'{"notification_type":"idle_prompt"}')
                process.stdin.flush()
                assert process.wait(timeout=4) == 0
                assert not process.stdout.read() and not process.stderr.read()

            assert posts == []
            hook("codex", "UserPromptSubmit", bindings, b"private prompt never posted")
            assert posts == [("target", callback, {
                "terminalId": bindings["PILSNER_TERMINAL_ID"],
                "token": bindings["PILSNER_ACTIVITY_TOKEN"], "state": "running",
            })]

    try:
        cli("daemon", "start")
        terminal = cli("rpc", "terminal.create", json.dumps({
            "cwd": str(root), "program": "/bin/sh",
            "command": shlex.join([sys.executable, "-B", str(Path(__file__).resolve()),
                                   "--child", str(binary), str(signals)]),
        }))
        ident = terminal["id"]
        eventually("disposable PTY", (signals / "ready").exists, bool)

        def activity():
            value = next(row for row in cli("rpc", "terminal.list", "{}") if row["id"] == ident)
            item = value.get("activity") or {}
            return item.get("state"), item.get("attentionReason")

        for index, (agent, event, state, reason) in enumerate(EVENTS):
            (signals / f"{index}.request").touch()
            eventually(f"hook {agent} {event}", (signals / f"{index}.done").exists, bool)
            eventually(f"activity after {event}", activity, lambda value: value == (state, reason))
        (signals / "stop").touch()
        cli("rpc", "terminal.close", json.dumps({"id": ident}))
    finally:
        try:
            if endpoint.exists():
                cli("daemon", "stop")
        finally:
            stop_owned_worker(worker)
            eventually("worker registration removed", worker.exists, lambda value: not value)
    print("PASS: real PTY hook activity, provider mapping, input bounds, callback validation and quiet no-ops")


if __name__ == "__main__":
    if sys.argv[1] == "--child":
        child(Path(sys.argv[2]), Path(sys.argv[3]))
    else:
        with tempfile.TemporaryDirectory(prefix="pilsner-hooks-") as work:
            run(Path(sys.argv[1]).resolve(strict=True), Path(work).resolve())
