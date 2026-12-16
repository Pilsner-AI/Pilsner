#!/usr/bin/env python3
"""Rehearse v18 -> v19 using two actual CLI builds, including restoration of the backup."""
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time


previous, current = (Path(arg).resolve(strict=True) for arg in sys.argv[1:])
assert previous != current
with tempfile.TemporaryDirectory(prefix="pilsner-upgrade-") as tmp:
    base = Path(tmp)
    host, restored, repo = base / "host", base / "restored", base / "project"
    repo.mkdir()
    env = {k: v for k, v in os.environ.items() if k in {"PATH", "TMPDIR", "SYSTEMROOT", "LANG"}}
    env["HOME"] = tmp

    def cli(binary, home, *args):
        run = subprocess.run([binary, "--home", home, "--json", *args], env=env,
                             capture_output=True, text=True, timeout=45, check=True)
        return json.loads(run.stdout)

    def stop(binary, home):
        cli(binary, home, "daemon", "stop")
        deadline = time.monotonic() + 15
        while (home / "runtime/endpoint.json").exists():
            assert time.monotonic() < deadline, "host failed to stop"
            time.sleep(0.05)

    def validate(path, schema):
        with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
            assert db.execute("PRAGMA user_version").fetchone() == (schema,)
            assert db.execute("SELECT min_reader,id FROM host").fetchone() == (schema, server)
            assert db.execute("SELECT id FROM workspaces").fetchall() == [(initial["id"],)]
            assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",)

    create = ("--key", "confirm-upgrade", "workspace", "create", repo)
    start = ("daemon", "start", "--listen", "127.0.0.1:0")
    server = cli(previous, host, *start)["serverId"]
    try:
        initial = cli(previous, host, *create)
    finally:
        stop(previous, host)
    validate(host / "data/pilsner.db", 18)
    assert cli(current, host, *start)["serverId"] == server
    try:
        assert cli(current, host, *create) == initial
        validate(host / "data/pilsner.db", 19)
    finally:
        stop(current, host)
    snapshot, = (host / "backups").glob("before-v18-to-v19-*.db")
    validate(snapshot, 18)
    assert cli(previous, restored, "daemon", "restore", snapshot)["serverId"] == server
    assert cli(previous, restored, *start)["serverId"] == server
    try:
        assert cli(previous, restored, *create) == initial
    finally:
        stop(previous, restored)
    validate(restored / "data/pilsner.db", 18)
    print("PASS: v18 to v19, pre-upgrade restore with previous binary, stable host and creation receipt")
