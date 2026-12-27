#!/usr/bin/env python3
"""Qualify standalone log configuration through disposable loopback workers."""
import json
import os
from pathlib import Path
import re
import select
import stat
import subprocess
import sys
import tempfile


def exercise(binary, root):
    home = root / "home"
    home.mkdir(mode=0o700)
    secret = "synthetic-log-secret"
    password = root / "password"
    password.write_text(secret)
    config = home / "config.json"
    saved = {
        "listen": "127.0.0.1:0",
        "relayEnabled": False,
        "passwordFile": str(password),
        "log": {
            "level": "error",
            "format": "pretty",
            "console": {"level": "info"},
            "file": {
                "level": "warn",
                "path": "unused.log",
                "rotate": {"maxSize": "1 MiB", "maxFiles": 9},
            },
        },
    }
    config.write_text(json.dumps(saved))
    base = {
        "PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root),
        "LANG": "C.UTF-8", "TOKIO_WORKER_THREADS": "2",
    }
    overrides = {
        "PILSNER_LOG_FILE_LEVEL": " INFO ",
        "PILSNER_LOG_FILE_PATH": str(home / "logs/custom/events.jsonl"),
        "PILSNER_LOG_FILE_ROTATE_SIZE": "256 B",
        "PILSNER_LOG_FILE_ROTATE_COUNT": "2",
        "PASEO_LOG_FILE_LEVEL": "fatal",
        "PASEO_LOG_CONSOLE_FORMAT": "json",
        "RUST_LOG": "trace",
    }
    path = Path(overrides["PILSNER_LOG_FILE_PATH"])
    cli = [str(binary), "--home", str(home), "--format", "json", "daemon"]

    def run(*command, env=None, error=None):
        proc = subprocess.run(
            [*cli, *command], env={**base, **(env or {})},
            text=True, capture_output=True, timeout=30,
        )
        assert secret not in proc.stdout + proc.stderr, proc
        if error:
            assert proc.returncode == 1 and json.loads(proc.stderr)["error"]["code"] == error, proc
            return None
        assert proc.returncode == 0 and not proc.stderr, proc
        return json.loads(proc.stdout)

    try:
        started = run("start", env=overrides)
        assert started["logPath"] == str(path)
        assert run("status")["logPath"] == str(path)
        assert not (path.parent.parent / "unused.log").exists()

        saved["log"]["file"]["path"] = "after-restart.log"
        config.write_text(json.dumps(saved))
        report = run("reload")
        assert report["restartRequiredPaths"] == ["log"], report
        assert run("status")["logPath"] == str(path)

        # A new CLI environment must not permit an unsafe replacement path.
        link = home / "logs/refuse"
        link.symlink_to(root, target_is_directory=True)
        run("restart", env={**overrides, "PILSNER_LOG_FILE_PATH": "refuse/escaped"},
            error="DAEMON_START_FAILED")
        assert run("status")["pid"] == started["pid"]
        assert not (root / "escaped").exists()

        restarted = run("restart", env=overrides)
        assert restarted["workerPid"] != started["pid"]
        assert run("status")["logPath"] == str(path)
        run("stop")
        # Two complete rotations should retain the three newest files.
        expected = [path, path.with_suffix(".jsonl.1"), path.with_suffix(".jsonl.2")]
        assert set(path.parent.iterdir()) == set(expected), list(path.parent.iterdir())
        events = []
        for entry in reversed(expected):
            assert stat.S_IMODE(entry.stat().st_mode) == 0o600
            size = entry.stat().st_size
            assert size <= 256, (entry.name, size)
            data = entry.read_text()
            assert not any(value in data for value in (secret, str(home), started["listen"]))
            for line in data.splitlines():
                row = json.loads(line)
                assert set(row) == {"event", "level", "message", "time"}, row
                events.append(row["event"])
        assert events == ["ready", "shutdown", "stopped"] * 2, events
        print("PASS: private rotated JSON, startup-only reload, reported active path, and unsafe restart refusal")

        # A fresh worker applies a smaller retention setting to the old family.
        run("start", env={**overrides, "PILSNER_LOG_FILE_ROTATE_COUNT": "1"})
        run("stop")
        assert set(path.parent.iterdir()) == set(expected[:2])

        # Foreground console stays pretty and the file stays JSON.
        proc = subprocess.Popen(
            [str(binary), "--home", str(home), "daemon", "run"], env={**base, **overrides},
            text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        try:
            assert select.select([proc.stderr], [], [], 10)[0], "missing console readiness"
            line = proc.stderr.readline()
            assert re.search(r" info ready: daemon ready$", line), line
            run("stop")
            stdout, stderr = proc.communicate(timeout=10)
            assert proc.returncode == 0 and not stdout, (stdout, stderr)
            assert re.search(r" info stopped: daemon stopped$", stderr)
            assert secret not in stderr and str(home) not in stderr, stderr
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.communicate(timeout=10)
        print("PASS: retention reduction, console format, and Pilsner-only environment")
    finally:
        run("stop")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-host-logging-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
