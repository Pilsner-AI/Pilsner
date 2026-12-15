#!/usr/bin/env python3
"""Exercise daemon status against disposable homes without starting providers."""
import fcntl
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost


SECRET = "synthetic-disposable-status-secret"


def exercise(binary, root):
    home = root / "home"
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2"}

    def call(*args, flags=(), extra=None, fail=False):
        reply = subprocess.run([binary, "--home", home, *flags, "daemon", "status", *args],
                               env={**env, **(extra or {})}, capture_output=True, text=True, timeout=10)
        assert SECRET not in reply.stdout + reply.stderr
        if fail:
            assert reply.returncode == 1 and not reply.stdout, reply
            return reply.stderr
        assert not reply.returncode and not reply.stderr, reply
        return reply.stdout

    def typed(*args, **kwargs):
        return json.loads(call("-o", "json", *args, **kwargs))

    stopped = typed()
    assert stopped["localDaemon"] == "stopped" and stopped["connectedDaemon"] == "not_probed"
    assert stopped["listen"] is None and stopped["pid"] is None
    assert stopped["configuredListen"] == "127.0.0.1:7878"
    assert stopped["home"] == str(home) and stopped["logPath"] == str(home / "logs/daemon.log")
    assert "localDaemon: stopped" in call()
    assert call("-q") == "daemon\n"
    assert "not running" in call("--json", fail=True)
    assert not home.exists()

    home.mkdir(mode=0o700)
    runtime = home / "runtime"
    runtime.mkdir(mode=0o700)
    dev = home / "must-not-start"
    password_file = root / "password"
    password_file.write_text(SECRET)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(password_file),
        "providers": {"codex": {"command": str(dev)}},
    }))
    lock_path = runtime / "host.lock"
    endpoint_path = runtime / "endpoint.json"
    lock_path.touch()
    assert typed()["localDaemon"] == "stopped"
    with lock_path.open("rb") as lock, socket.create_server(("127.0.0.1", 0)) as idle:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        not_ready = typed()
        assert not_ready["localDaemon"] == "not_ready" and not_ready["connectedDaemon"] == "not_probed"
        assert not_ready["configuredListen"] == "127.0.0.1:0"
        endpoint_path.write_text(SECRET)
        broken = typed()
        assert broken["localDaemon"] == "not_ready" and "not readable" in broken["note"]
        endpoint_path.write_text(json.dumps({
            "listen": f"127.0.0.1:{idle.getsockname()[1]}", "pid": 123, "serverId": "fixture-stale",
        }))
        unreadied = typed()
        assert unreadied["localDaemon"] == "running" and unreadied["connectedDaemon"] == "auth_required"
    idle = typed()
    assert idle["localDaemon"] == "stopped" and idle["connectedDaemon"] == "not_probed"
    assert "stale endpoint" in idle["note"] and idle["listen"] is None
    assert set(p.name for p in runtime.iterdir()) == {"host.lock", "endpoint.json"}
    endpoint_path.unlink()
    print("PASS: status observes stopped, starting, and stale disposable homes without creating state")

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        snapshot = json.loads(call("--json"))
        assert set(snapshot) == {"serverId", "version", "pid", "status"} and snapshot["status"] == "running"
        view = typed()
        assert view["localDaemon"] == "running" and view["connectedDaemon"] == "reachable"
        assert view["pid"] == view["workerPid"] == endpoint["pid"] == snapshot["pid"]
        assert view["serverId"] == snapshot["serverId"] == endpoint["serverId"]
        assert view["daemonVersion"] == snapshot["version"] and view["listen"] == endpoint["listen"]
        assert "connectedDaemon: reachable" in call()
        url = f"ws://{endpoint['listen']}/ws"
        missing = json.loads(call("-o", "json", flags=("--host", url), fail=True))
        assert missing["error"]["code"] == "AUTH_REQUIRED"
        invalid = json.loads(call("-o", "json", flags=("--host", url),
                                  extra={"PILSNER_PASSWORD": SECRET+"-wrong"}, fail=True))
        assert invalid["error"]["code"] == "AUTH_FAILED"
        remote = typed(flags=("--host", url), extra={"PILSNER_PASSWORD": SECRET})
        assert remote["connectedDaemon"] == "reachable" and remote["serverId"] == endpoint["serverId"]
        assert "home" not in remote and "logPath" not in remote
        # An inconsistent endpoint identity may be present after an interrupted startup.
        endpoint_path.write_text(json.dumps({**endpoint, "pid": endpoint["pid"] + 1}))
        rejected = typed()
        assert rejected["connectedDaemon"] == "unreachable" and "workerPid" not in rejected
        endpoint_path.write_text(json.dumps(endpoint))
        assert typed()["connectedDaemon"] == "reachable"
        print("PASS: authenticated local and remote status, raw snapshot, and identity mismatch refusal")

    assert typed()["localDaemon"] == "stopped"


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-daemon-status-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
