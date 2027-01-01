#!/usr/bin/env python3
"""Manage disposable daemons and test stale and startup records on loopback."""
import fcntl
import json
import os
from pathlib import Path
import socket
import stat
import subprocess
import sys
import tempfile
import time


SECRET = "synthetic-lifecycle-password"


def exercise(binary, root):
    home = root / "home"
    runtime = home / "runtime"
    endpoint = runtime / "endpoint.json"
    host_lock = runtime / "host.lock"
    log_path = home / "logs/daemon.log"
    local_env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
                 "TOKIO_WORKER_THREADS": "2"}

    def run(*args, target=home, env=None, flags=("--format", "json"), error=None):
        result = subprocess.run(
            [binary, "--home", target, *flags, "daemon", *args],
            env={**local_env, **(env or {})}, text=True, capture_output=True, timeout=65,
        )
        assert SECRET not in result.stdout + result.stderr, result
        if error is not None:
            assert result.returncode == 1 and not result.stdout, result
            assert json.loads(result.stderr)["error"]["code"] == error, result
        else:
            assert result.returncode == 0 and not result.stderr, result
        return result.stdout

    def report(*args, **kwargs):
        return json.loads(run(*args, **kwargs))

    assert report("stop") == {
        "action": "not_running", "home": str(home), "pid": None,
        "forced": False, "usedLifecycleRpc": False,
    }
    run("restart", error="DAEMON_NOT_RUNNING")
    for name in ("PILSNER_AGENT_ID", "PILSNER_WORKSPACE_ID"):
        for command in ("start", "stop", "restart"):
            run(command, env={name: SECRET}, error="DAEMON_LIFECYCLE_SCOPE")
    remote = {"PILSNER_HOST": f"ws://{SECRET}"}
    run("start", env=remote, error="DAEMON_LIFECYCLE_LOCAL_ONLY")
    run("restart", env=remote, error="DAEMON_LIFECYCLE_LOCAL_ONLY")
    assert not home.exists()

    home.mkdir(mode=0o755)
    home.chmod(0o755)
    run("start", error="DAEMON_HOME_UNSAFE")
    assert list(home.iterdir()) == []
    home.chmod(0o700)
    alias = root / "home-link"
    alias.symlink_to(home, target_is_directory=True)
    run("start", target=alias, error="DAEMON_HOME_UNSAFE")
    runtime.mkdir(mode=0o700)
    safe = root / "untouched"
    safe.write_text(SECRET)
    endpoint.symlink_to(safe)
    run("start", error="DAEMON_HOME_UNSAFE")
    assert safe.read_text() == SECRET and not log_path.exists()
    endpoint.unlink()
    host_lock.touch()

    endpoint.write_text(SECRET)
    endpoint.chmod(0o600)
    with host_lock.open("rb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        for command in ("start", "stop", "restart"):
            run(command, "--timeout", "0.15", error="DAEMON_NOT_READY")
        assert not log_path.exists() and endpoint.read_text() == SECRET
    lifecycle_lock = runtime / "lifecycle.lock"
    with lifecycle_lock.open("rb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        run("start", error="DAEMON_LIFECYCLE_BUSY")
        assert not log_path.exists()
    print("PASS: stopped and not-ready classification, private paths, scope refusal, and lifecycle lock")

    password = root / "password"
    password.write_text(SECRET)
    config = home / "config.json"
    config.write_text(json.dumps({"listen": "127.0.0.1:0", "passwordFile": str(password)}))
    with socket.create_server(("127.0.0.1", 0)) as stale_listener:
        stale = json.dumps({
            "listen": f"127.0.0.1:{stale_listener.getsockname()[1]}",
            "pid": os.getpid(), "serverId": SECRET,
        })
        endpoint.write_text(stale)
        assert report("stop")["action"] == "not_running"
        assert endpoint.read_text() == stale
        try:
            started = report("start")
            assert started["action"] == "started" and started["pid"] != os.getpid()
            assert started["home"] == str(home) and started["logPath"] == str(log_path)
            assert started["listen"].startswith("127.0.0.1:") and not started["listen"].endswith(":0")
            assert stat.S_IMODE(log_path.stat().st_mode) == 0o600
            stale_listener.setblocking(False)
            try:
                conn, _ = stale_listener.accept()
            except BlockingIOError:
                pass
            else:
                conn.close()
                raise AssertionError("lifecycle connected to an unowned endpoint")

            raw = report("status", flags=("--json",))
            assert report("start", flags=("--json",)) == raw
            assert report("start") == {**started, "action": "already_running"}
            assert run("start", flags=("--quiet",)) == f"{started['pid']}\n"
            assert "Already running: PID" in run("start", flags=())
            assert run("start", flags=("--format", "yaml")).startswith("---\n")

            # Reject an invalid replacement before stopping the verified daemon.
            run("restart", "--listen", SECRET, error="DAEMON_START_FAILED")
            run("restart", "--web", str(root / "missing"), error="DAEMON_START_FAILED")
            tunnels = home / "data/tunnel-profiles.json"
            tunnels.write_text(SECRET)
            run("restart", error="DAEMON_START_FAILED")
            tunnels.unlink()
            assert report("status", flags=("--json",)) == raw
            restarted = report("restart")
            assert restarted["action"] == "restarted" and restarted["target"] == str(home)
            assert restarted["acknowledged"] and restarted["supervisorPid"] is None
            assert restarted["previousWorkerPid"] == raw["pid"] != restarted["workerPid"]
            current = report("status", flags=("--json",))
            assert current["serverId"] == raw["serverId"] and current["pid"] == restarted["workerPid"]
            assert report("restart", flags=("--json",))["serverId"] == raw["serverId"]
            stopped = report("stop")
            assert stopped["action"] == "stopped" and stopped["usedLifecycleRpc"]
            assert not endpoint.exists()
            assert report("stop", flags=("--json",)) == {"stopping": False}
            print("PASS: stale endpoint ignored, raw and structured views, and confirmed local restart and stop")

            rows = [json.loads(line) for line in log_path.read_text().splitlines()]
            assert [row["event"] for row in rows] == ["ready", "shutdown", "stopped"] * 3
            assert all(set(row) == {"event", "level", "message", "time"} for row in rows)
            text = log_path.read_text()
            for private in (str(home), str(password), SECRET, raw["serverId"], started["listen"]):
                assert private not in text
            log_path.chmod(0o644)
            remote_port = report("start")["listen"]
            assert stat.S_IMODE(log_path.stat().st_mode) == 0o600
            result = report("stop", env={
                "PILSNER_HOST": f"ws://{remote_port}/ws", "PILSNER_PASSWORD": SECRET,
            })
            assert result == {"action": "shutdown_requested", "host": "Remote endpoint"}
            # A remote acknowledgement precedes endpoint removal and lock release.
            # Check completion independently before the cleanup command inspects the home.
            end = time.monotonic() + 15
            with host_lock.open("rb") as lock:
                while True:
                    try:
                        fcntl.flock(lock, fcntl.LOCK_SH | fcntl.LOCK_NB)
                        break
                    except BlockingIOError:
                        if time.monotonic() >= end:
                            raise AssertionError("remote stop did not release the host lock") from None
                        time.sleep(0.025)
                assert not endpoint.exists(), "remote stop left a stale endpoint"
            print("PASS: remote stop acknowledged, endpoint removed and host lock released")
        finally:
            report("stop")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-daemon-lifecycle-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
