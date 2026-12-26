#!/usr/bin/env python3
"""Exercise standalone deployment precedence over disposable loopback workers."""
from http.client import HTTPResponse
import json
import os
from pathlib import Path
import socket
import select
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_voice_journey import Wire


def exercise(binary, root):
    home = root / "host"
    home.mkdir(mode=0o700)
    saved_dist = home / "site assets"
    env_dist = root / "override assets"
    default_dist = home / "web"
    for directory, marker in [(saved_dist, "saved"), (env_dist, "override"), (default_dist, "default")]:
        directory.mkdir(mode=0o700)
        (directory / "index.html").write_text(marker)
    config = home / "config.json"
    saved = {
        "listen": "127.0.0.1:7689", "hostnames": ["saved.test"],
        "relayEnabled": False,
        "webUi": {"enabled": True, "distDir": saved_dist.name},
    }

    def write():
        config.write_text(json.dumps(saved))

    write()
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root),
           "LANG": "C.UTF-8", "TOKIO_WORKER_THREADS": "2"}
    deployment = {
        "PILSNER_LISTEN": "127.0.0.1:0",
        "PILSNER_HOSTNAMES": ".added.test",
        "PILSNER_ALLOWED_HOSTS": "shadowed.test",
        "PILSNER_WEB_UI_DIST_DIR": str(env_dist),
        "PASEO_HOSTNAMES": "true",
        "PASEO_LISTEN": "0.0.0.0:1",
        "PASEO_WEB_UI_ENABLED": "false",
        "PASEO_WEB_UI_DIST_DIR": "/invalid",
    }

    def cli(*args, extra=None, error=None):
        result = subprocess.run(
            [binary, "--home", home, "--format", "json", "daemon", *args],
            env={**env, **(extra or {})}, capture_output=True, text=True, timeout=45,
        )
        if error:
            assert result.returncode == 1 and json.loads(result.stderr)["error"]["code"] == error, result
            return None
        assert result.returncode == 0 and not result.stderr, result
        return json.loads(result.stdout)

    def http(listen, authority, path="/", headers=""):
        host, port = listen.rsplit(":", 1)
        with socket.create_connection((host, int(port)), timeout=5) as sock:
            sock.sendall(f"GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n{headers}\r\n".encode())
            response = HTTPResponse(sock)
            response.begin()
            return response.status, response.read().decode()

    try:
        started = cli("start", extra=deployment)
        addr = started["listen"]
        assert addr.startswith("127.0.0.1:") and addr != saved["listen"]
        for host in ("saved.test", "added.test", "nested.added.test", "localhost"):
            assert http(addr, host) == (200, "override")
        for host in ("shadowed.test", "other.test"):
            assert http(addr, host)[0] == 403
        assert json.loads(http(addr, "localhost", "/healthz")[1]) == {"status": "ok"}
        assert http(addr, "localhost", "/ws")[0] != 200
        link = env_dist / "unexpected"
        link.symlink_to(config)
        cli("restart", extra=deployment, error="DAEMON_START_FAILED")
        assert cli("status")["pid"] == started["pid"]
        link.unlink()

        saved["listen"] = "127.0.0.1:7690"
        saved["hostnames"] = ["new.test"]
        saved["webUi"]["distDir"] = "invalid-missing-directory"
        write()
        changes = cli("reload")
        assert set(changes["overrideControlledPaths"]) == {"listen", "webUi.distDir"}, changes
        assert changes["appliedPaths"] == ["hostnames"], changes
        assert http(addr, "new.test") == (200, "override")
        assert http(addr, "saved.test")[0] == 403
        assert http(addr, "nested.added.test") == (200, "override")
        cli("stop")
        print("PASS: independent web and listen overrides, live hostname union, no unsafe restart")

        cli("start", extra={"PILSNER_LISTEN": "127.0.0.1:0"}, error="DAEMON_START_FAILED")
        saved["webUi"] = {"enabled": True}
        write()
        started = cli("start", "--listen", "127.0.0.1:0", extra={
            "PILSNER_LISTEN": "invalid-ignored-by-cli", "PILSNER_ALLOWED_HOSTS": "alias.test",
        })
        assert http(started["listen"], "alias.test") == (200, "default")
        cli("stop")

        started = cli("start", "--listen", "127.0.0.1:0", "--web", str(saved_dist), extra={
            "PILSNER_WEB_UI_ENABLED": "false",
        })
        assert http(started["listen"], "new.test") == (200, "saved")
        cli("stop")
        started = cli("start", "--listen", "127.0.0.1:0", extra={"PILSNER_WEB_UI_ENABLED": "false"})
        assert http(started["listen"], "localhost")[0] == 404
        cli("stop")
        cli("start", extra={"PILSNER_LISTEN": "0.0.0.0:0"}, error="DAEMON_LOCAL_LISTENER_REQUIRED")
        print("PASS: alias, CLI priority, web enable/disable, and remote-bind refusal")

        (default_dist / "index.html").write_text("<html><head></head><body>Hint</body></html>")
        saved["trustedProxies"] = ["192.0.2.0/24"]
        write()
        forwarded = "X-Forwarded-Proto: https\r\nX-Forwarded-Host: other.test\r\n"

        def hint(secure):
            status, body = http(addr, "new.test", "/project/fixture", forwarded)
            assert status == 200 and "other.test" not in body
            assert f"const useTls={str(secure).lower()}||location.protocol" in body
            assert http(addr, "other.test", "/", forwarded)[0] == 403

        args = ("start", "--listen", "127.0.0.1:0")
        addr = cli(*args, extra={"PASEO_TRUSTED_PROXIES":"true"})["listen"]
        hint(False)
        saved["trustedProxies"] = ["loopback"]
        write()
        assert cli("reload")["appliedPaths"] == ["trustedProxies"]
        hint(True)
        cli("stop")
        addr = cli(*args, extra={"PILSNER_TRUSTED_PROXIES":"off"})["listen"]
        hint(False)
        saved["trustedProxies"] = ["127.0.0.1/32"]
        write()
        assert cli("reload")["overrideControlledPaths"] == ["trustedProxies"]
        hint(False)
        cli("stop")
        cli(*args, extra={"PILSNER_TRUSTED_PROXIES":"bad-cidr"}, error="DAEMON_START_FAILED")
        print("PASS: forwarded TLS is restricted by the immediate proxy, reload and environment precedence")

        with socket.create_server(("127.0.0.1", 0)) as relay:
            saved["relayEnabled"] = True
            saved["relayUrl"] = f"ws://127.0.0.1:{relay.getsockname()[1]}"
            write()
            proc = subprocess.Popen(
                [binary, "--home", home, "daemon", "run", "--listen", "127.0.0.1:0"],
                env={**env, "PILSNER_RELAY_ENABLED": "false"}, stderr=subprocess.PIPE,
                text=True,
            )
            try:
                assert select.select([proc.stderr], [], [], 10)[0], "foreground daemon not ready"
                assert json.loads(proc.stderr.readline())["event"] == "ready"
                endpoint = json.loads((home / "runtime/endpoint.json").read_text())
                credential = (home / "runtime/local-credential").read_text()
                with Wire(endpoint["listen"], credential, str(uuid4())) as wire:
                    assert wire.server_info["pilsnerPairingRelayFingerprint"] is None
                saved["relayEnabled"] = False
                write()
                assert cli("reload")["overrideControlledPaths"] == ["relayEnabled"]
                cli("stop")
                assert proc.wait(timeout=10) == 0
            finally:
                if proc.poll() is None:
                    proc.terminate()
                    proc.wait(timeout=10)
            assert not select.select([relay], [], [], 0)[0], "disabled relay was contacted"

            saved["relayEnabled"] = True
            write()
            started = cli("start", "--listen", "127.0.0.1:0",
                extra={"PILSNER_RELAY_ENABLED": "false", "PASEO_RELAY_ENABLED": "false"})
            credential = (home / "runtime/local-credential").read_text()
            with Wire(started["listen"], credential, str(uuid4())) as wire:
                assert isinstance(wire.server_info["pilsnerPairingRelayFingerprint"], str)
            cli("stop")
        print("PASS: foreground relay override and managed relay isolation")

    finally:
        cli("stop")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-host-deployment-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
