#!/usr/bin/env python3
"""Validate forced-stop refusal and graceful preference using only temporary processes."""
import fcntl
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost


def exercise(binary, root):
    home = root / "owner"
    home.mkdir(mode=0o700)
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath,
           "LANG": "C.UTF-8", "TOKIO_WORKER_THREADS": "2"}
    (home / "config.json").write_text('{"listen":"127.0.0.1:0"}')

    def stop(*args, err=None, extra=None):
        reply = subprocess.run([binary, "--home", home, "--format", "json", "daemon", "stop", *args],
                               env={**env, **(extra or {})}, cwd=root, text=True,
                               capture_output=True, timeout=30)
        if err:
            assert reply.returncode != 0 and not reply.stdout, reply
            if err in ("DAEMON_LIFECYCLE_LOCAL_ONLY", "DAEMON_NOT_READY", "DAEMON_LIFECYCLE_SCOPE"):
                assert json.loads(reply.stderr)["error"]["code"] == err, reply
            else:
                assert err in reply.stderr, reply
            return None
        assert reply.returncode == 0, reply
        return json.loads(reply.stdout)

    stop("--force", "--host", "127.0.0.1:1", err="DAEMON_LIFECYCLE_LOCAL_ONLY")
    stop("--force", "--key", "synthetic", err="DAEMON_LIFECYCLE_LOCAL_ONLY")
    stop("--force", "--keep-terminals", err="cannot be used with")
    stop("--kill-timeout", "1", err="required arguments")
    stop("--force", extra={"PILSNER_AGENT_ID": "fixture"}, err="DAEMON_LIFECYCLE_SCOPE")
    assert not (home / "runtime").exists()

    runtime = home / "runtime"
    runtime.mkdir(mode=0o700)
    lock_path = runtime / "host.lock"
    endpoint = runtime / "endpoint.json"
    child = subprocess.Popen([sys.executable, "-B", "-c", "import time; time.sleep(20)"],
                             cwd=root, env=env, stdout=subprocess.DEVNULL)
    try:
        endpoint.write_text(json.dumps({"pid": child.pid, "serverId": "stale-fixture",
                                        "listen": "127.0.0.1:1"}))
        endpoint.chmod(0o600)
        with lock_path.open("wb") as lock:
            lock_path.chmod(0o600)
            fcntl.flock(lock, fcntl.LOCK_EX)
            stop("--force", "--timeout", "0.3", "--kill-timeout", "0.3", err="DAEMON_NOT_READY")
            assert child.poll() is None
        assert stop("--force")["action"] == "not_running"
        assert child.poll() is None
    finally:
        child.terminate()
        child.wait(timeout=5)
        endpoint.unlink(missing_ok=True)

    with FixtureHost(binary, home, env) as daemon:
        live = daemon.start()
        result = stop("--force", "--timeout", "15", "--kill-timeout", "0.5")
        assert result["action"] == "stopped" and result["pid"] == live["pid"], result
        assert not result["forced"] and result["usedLifecycleRpc"], result
        assert daemon.child.wait(timeout=10) == 0
        daemon.child = None
    print("PASS: force is local-only, refuses a stale PID, and prefers authenticated graceful stop")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-force-stop-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
