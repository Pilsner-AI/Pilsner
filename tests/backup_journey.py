#!/usr/bin/env python3
"""Recover committed host state from a live SQLite snapshot, without a provider."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

binary = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory(prefix="pilsner-backup-") as base:
    root = Path(base)
    env = {k: v for k, v in os.environ.items() if k in {"PATH", "TMPDIR", "LANG", "SYSTEMROOT"}}
    env["HOME"] = base
    original, restored = root / "source", root / "restored"

    def run(home, *args, fail=False):
        result = subprocess.run([binary, "--home", home, "--json", *args], env=env,
                                capture_output=True, text=True, timeout=30)
        if fail:
            assert result.returncode, args
            return result.stderr
        assert result.returncode == 0, (args, result.stderr)
        return json.loads(result.stdout)

    project = root / "project"
    project.mkdir()
    server = run(original, "daemon", "start", "--listen", "127.0.0.1:0")
    try:
        create = ("--key", "saved-receipt", "workspace", "create", str(project))
        workspace = run(original, *create)
        saved = run(original, "daemon", "backup")
        assert saved["serverId"] == server["serverId"]
        path = Path(saved["path"])
        assert path.parent == original / "backups"
        assert "another daemon" in run(original, "daemon", "restore", path, fail=True)
        run(original, "workspace", "archive", workspace["id"])
    finally:
        run(original, "daemon", "stop")

    broken = root / "broken.db"
    broken.write_bytes(b"not a database")
    run(restored, "daemon", "restore", broken, fail=True)
    data = restored / "data"
    assert not list(data.iterdir())
    sidecar = data / "pilsner.db-wal"
    sidecar.write_bytes(b"unrelated")
    assert "empty data" in run(restored, "daemon", "restore", path, fail=True)
    assert sidecar.read_bytes() == b"unrelated"
    sidecar.unlink()
    assert run(restored, "daemon", "restore", path)["serverId"] == server["serverId"]
    assert "empty data" in run(restored, "daemon", "restore", path, fail=True)
    new = run(restored, "daemon", "start", "--listen", "127.0.0.1:0")
    try:
        assert new["serverId"] == server["serverId"]
        assert run(restored, *create) == workspace
        assert not run(restored, "workspace", "inspect", workspace["id"])["archived"]
        print("PASS: live backup, invalid source, sidecar and overwrite refusal, restored host and receipt.")
    finally:
        run(restored, "daemon", "stop")
