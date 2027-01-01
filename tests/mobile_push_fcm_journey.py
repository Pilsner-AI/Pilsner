#!/usr/bin/env python3
"""Drive the real host and Rust receipt adapter against a loopback FCM server."""
from contextlib import contextmanager
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
from queue import Empty, Queue
import stat
import subprocess
import sys
import tempfile
from threading import Thread
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire
from mobile_push_adapter_journey import wait


TOKEN = "fcm:fixture-only"
EXPECTED = {"message": {
    "token": "fixture-only",
    "notification": {"title": "Pilsner", "body": "Open Pilsner to view activity."},
    "data": {"pilsnerActivity": "1"},
    "android": {"ttl": "0s"},
}}


@contextmanager
def fcm():
    requests = Queue()

    class FcmHandler(BaseHTTPRequestHandler):
        count = 0

        def log_message(self, *_):
            pass

        def do_POST(self):
            try:
                size = int(self.headers["Content-Length"])
                assert 0 < size < 4096
                valid = (
                    self.path == "/v1/projects/fixture/messages:send"
                    and self.headers["Content-Type"] == "application/json"
                    and self.headers["Authorization"] == "Bearer fixture-only-bearer"
                    and json.loads(self.rfile.read(size)) == EXPECTED
                )
            except (AssertionError, TypeError, ValueError):
                valid = False
            FcmHandler.count += 1
            count = FcmHandler.count
            status, result = (
                (400, {}) if not valid else
                (503, {"error": {"status": "UNAVAILABLE"}}) if count == 1 else
                (200, {"name": "projects/fixture/messages/accepted"}) if count == 2 else
                (400, {})
            )
            body = json.dumps(result).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            requests.put((count, valid, status))

    with HTTPServer(("127.0.0.1", 0), FcmHandler) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"127.0.0.1:{server.server_port}", requests
        finally:
            server.shutdown()
            thread.join()


@contextmanager
def adapter(test_binary, env, socket, fixture_env, case="loopback_adapter"):
    with subprocess.Popen(
        [test_binary, "--ignored", "--exact", f"connected_test::{case}"],
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        env={**env, **fixture_env},
    ) as child:
        try:
            wait(lambda: socket.is_socket() and child.poll() is None, "adapter did not bind")
            assert stat.S_IMODE(socket.stat().st_mode) == 0o600
            yield
        finally:
            if child.poll() is None:
                child.terminate()
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=5)
                raise
            assert child.returncode == 0, "fixture adapter exited unsuccessfully"
            assert not socket.exists(), "fixture adapter left its socket"


@contextmanager
def push_host(binary, root, token):
    home, checkout = root / "host", root / "checkout"
    home.mkdir(mode=0o700)
    checkout.mkdir()
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root),
           "PILSNER_HOME": str(home), "LANG": "C.UTF-8", "TOKIO_WORKER_THREADS": "2"}
    providers = {name: {"disabled": True, "probe": False} for name in
                 ("claude", "copilot", "omp", "opencode", "pi")}
    providers["codex"] = {"command": "python3", "probe": False, "args": [
        "-B", str(Path(__file__).resolve().with_name("provider_children_fixture.py"))]}
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "relayEnabled": False, "providers": providers,
        "mobilePushDelivery": True, "mobilePushTransport": "socketReceipts",
    }))
    socket = home / "identity/mobile-push-v2.sock"
    with FixtureHost(binary, home, env) as host:
        listen = host.start()["listen"]
        credential = (home / "runtime/local-credential").read_text().strip()
        phone = uuid4().hex
        with Wire(listen, credential, phone, client_type="mobile") as mobile:
            mobile.send("register_push_token", token=token)
            mobile.send("ping", requestId="barrier")
            mobile.receive("pong", "barrier")
        with Wire(listen, credential, uuid4().hex, client_type="cli") as owner, \
                Wire(listen, credential, phone, client_type="mobile") as background:
            # A suspended app can retain an open socket and an active subscription.
            background.send("session.events.set_subscription.request", requestId="watch",
                            events=["agent_attention_required"], notifications=True)
            background.receive("session.events.set_subscription.response", "watch")
            for visible in (True, False):
                background.send("client_heartbeat", deviceType="mobile", appVisible=visible,
                                lastActivityAt=datetime.now(timezone.utc).isoformat())
            background.send("ping", requestId="background")
            background.receive("pong", "background")

            def rpc(action, **args):
                rid = uuid4().hex
                owner.send("pilsner.request", action=action, args=args, requestId=rid)
                return owner.receive("pilsner.response", rid)["result"]

            def status():
                rid = uuid4().hex
                owner.send("get_daemon_config_request", requestId=rid)
                push = owner.receive("get_daemon_config_response", rid)["config"]["mobilePush"]
                assert push["mode"] == "socket" and push["providerReceipts"]
                assert token.split(":", 1)[1] not in json.dumps(push)
                return push["status"]

            assert status()["devices"] == 1
            workspace = rpc("workspace.create", cwd=str(checkout))

            def finish_agent(title):
                agent = rpc("agent.create", workspaceId=workspace["id"], provider="codex",
                            title=title)["id"]
                rpc("agent.send", id=agent, prompt="Discover children")
                wait(lambda: rpc("agent.get", id=agent).get("attentionReason") == "finished",
                     "fixture agent did not produce completion attention")
                return agent

            def unregister():
                rid = uuid4().hex
                background.send("push.unregister.request", token=token, requestId=rid)
                background.receive("push.unregister.response", rid)
                assert status()["devices"] == 0

            yield env, socket, status, finish_agent, unregister


def assert_no_delivery(requests):
    # The daemon polls the outbox every two seconds.
    try:
        requests.get(timeout=4.5)
    except Empty:
        pass
    else:
        raise AssertionError("extra provider request after revocation")


def exercise(binary, adapter_test, root):
    with push_host(binary, root, TOKEN) as (env, socket, status, finish_agent, unregister), \
            fcm() as (address, requests), \
            adapter(adapter_test, env, socket, {"PILSNER_FCM_FIXTURE": address}):
        first = finish_agent("Private first fixture title")
        assert requests.get(timeout=15) == (1, True, 503)

        def retry_recorded():
            current = status()
            return (current["pending"] == 1 and current["accepted"] == current["failed"] == 0
                    and current["lastError"] == "provider_unavailable")

        wait(retry_recorded, "host did not persist the retryable provider receipt")
        assert requests.get(timeout=15) == (2, True, 200)
        wait(lambda: status()["accepted"] == 1, "host did not persist FCM acceptance")
        result = status()
        assert result["devices"] == 1
        assert result["pending"] == result["handedOff"] == result["failed"] == 0
        assert result["lastError"] is None

        unregister()
        assert finish_agent("Private second fixture title") != first
        assert_no_delivery(requests)
        final = status()
        assert final["accepted"] == 1 and final["lastError"] is None
        assert final["devices"] == final["pending"] == final["handedOff"] == final["failed"] == 0
    print("PASS: two private FCM requests (503 then 200), one host acceptance, zero after revocation")


def adapter_test_binary():
    manifest = Path(__file__).resolve().parents[1] / "tools/mobile-push-adapter/Cargo.toml"
    output = subprocess.check_output([
        "cargo", "test", "--offline", "--locked", "--manifest-path", manifest,
        "--no-run", "--message-format=json-render-diagnostics",
    ], text=True)
    candidates = [item["executable"] for item in map(json.loads, output.splitlines())
                  if item.get("reason") == "compiler-artifact" and item.get("executable")
                  and item["profile"]["test"] and item["target"]["name"] == "pilsner-mobile-push-adapter"]
    if len(candidates) != 1:
        raise RuntimeError("Expected exactly one mobile push adapter test executable")
    return Path(candidates[0]).resolve(strict=True)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: mobile_push_fcm_journey.py PILSNER")
    adapter_test = adapter_test_binary()
    with tempfile.TemporaryDirectory(prefix="push-fcm-") as scratch:
        exercise(Path(sys.argv[1]).resolve(strict=True), adapter_test, Path(scratch))
