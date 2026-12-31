#!/usr/bin/env python3
"""Exercise the two production binaries offline without contacting a push provider."""
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


def wait(check, description):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        if check():
            return
        time.sleep(.05)
    raise AssertionError(description)


def exercise(binary, adapter, root):
    home, checkout = root / "host", root / "checkout"
    home.mkdir(mode=0o700)
    checkout.mkdir()
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root),
           "PILSNER_HOME": str(home), "LANG": "C.UTF-8", "TOKIO_WORKER_THREADS": "2"}
    # An APNs-only profile plus an FCM-only registration forces a deterministic
    # provider configuration rejection before the HTTP client can issue a request.
    key = root / "synthetic.p8"
    subprocess.run(["openssl", "genpkey", "-algorithm", "EC", "-pkeyopt",
                    "ec_paramgen_curve:prime256v1", "-out", key], env=env, check=True, timeout=10)
    key.chmod(0o600)
    profile = root / "profile.json"
    profile.write_text(json.dumps({"apns": {
        "team_id": "TEAMID0000", "key_id": "KEYID00000", "topic": "example.invalid.fixture",
        "key_file": str(key),
    }}))
    profile.chmod(0o600)
    providers = {p: {"disabled": True, "probe": False} for p in
                 ("claude", "copilot", "omp", "opencode", "pi")}
    providers["codex"] = {"command": "python3", "probe": False, "args": [
        "-B", str(Path(__file__).resolve().with_name("provider_children_fixture.py"))]}
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "relayEnabled": False, "providers": providers,
        "mobilePushDelivery": True, "mobilePushTransport": "socketReceipts",
    }))
    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        credential = (home / "runtime/local-credential").read_text().strip()
        with Wire(endpoint["listen"], credential, uuid4().hex, client_type="mobile") as mobile:
            assert mobile.server_info["features"]["pushNotificationPreferences"]
            mobile.send("register_push_token", token="fcm:fixture-only")
            mobile.send("ping", requestId="barrier")
            mobile.receive("pong", "barrier")
        socket = home / "identity/mobile-push-v2.sock"
        with subprocess.Popen([adapter, profile], env=env, stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
            try:
                wait(lambda: socket.is_socket() and child.poll() is None, "adapter did not bind")
                assert stat.S_IMODE(socket.stat().st_mode) == 0o600
                with Wire(endpoint["listen"], credential, uuid4().hex, client_type="cli") as owner:
                    def rpc(action, **args):
                        rid = uuid4().hex
                        owner.send("pilsner.request", action=action, args=args, requestId=rid)
                        return owner.receive("pilsner.response", rid)["result"]

                    def status():
                        rid = uuid4().hex
                        owner.send("get_daemon_config_request", requestId=rid)
                        push = owner.receive("get_daemon_config_response", rid)["config"]["mobilePush"]
                        assert push["mode"] == "socket" and push["providerReceipts"]
                        assert "fixture-only" not in json.dumps(push)
                        return push["status"]

                    assert status()["devices"] == 1
                    workspace = rpc("workspace.create", cwd=str(checkout))
                    agent = rpc("agent.create", workspaceId=workspace["id"], provider="codex",
                                title="Private fixture title")
                    rpc("agent.send", id=agent["id"], prompt="Discover children")
                    wait(lambda: status()["failed"] == 1, "no failure receipt")
                    result = status()
                    assert result["lastError"] == "invalid_credentials"
                    assert result["pending"] == result["accepted"] == result["handedOff"] == 0
                    assert result["devices"] == 1
            finally:
                if child.poll() is None:
                    child.terminate()
                try:
                    out, err = child.communicate(timeout=5)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()
                    raise
            assert child.returncode == 0 and not out and not err
            assert not socket.exists()
    print("PASS: daemon and adapter exchanged one private failure receipt, retained the device and removed the socket")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="push-v2-") as scratch:
        exercise(*(Path(arg).resolve(strict=True) for arg in sys.argv[1:]), Path(scratch))
