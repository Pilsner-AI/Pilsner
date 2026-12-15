#!/usr/bin/env python3
"""Recover committed host state from a live SQLite snapshot, without a provider."""
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile

from cli_deadlines import cli_timeout

binary = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory(prefix="pilsner-backup-") as base:
    root = Path(base)
    env = {k: v for k, v in os.environ.items() if k in {"PATH", "TMPDIR", "LANG", "SYSTEMROOT"}}
    env["HOME"] = base
    original, restored = root / "source", root / "restored"

    def run(home, *args, fail=False):
        result = subprocess.run([binary, "--home", home, "--json", *args], env=env,
                                capture_output=True, text=True, timeout=cli_timeout(args, 30))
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

    # A large archive must neither prevent a normal restore nor hide a later conflict.
    many = root / "large-home"
    snapshot = root / "large.db"
    shutil.copyfile(path, snapshot)
    project_id = workspace["projectId"]
    bucket = hashlib.sha256(project_id.encode()).hexdigest()
    parent = many.resolve() / "worktrees" / bucket
    ids = [f"wks_{index:016x}" for index in range(1100)]
    with closing(sqlite3.connect(snapshot)) as db, db:
        db.executemany("""INSERT INTO workspaces(id,project_id,name,cwd,kind,archived)
                          VALUES (?,?,'archived',?,'worktree',1)""",
                       [(item, project_id, str(parent / item)) for item in ids])
        db.executemany("""INSERT INTO operations(kind,key,digest,resource_id,phase)
                          VALUES (?,?,zeroblob(32),?,'created')""",
                       [("workspace" if i % 2 else "scheduled_workspace", item, item)
                        for i, item in enumerate(ids)])
        db.execute("UPDATE workspaces SET cwd=? WHERE id=?", (str(root / "old"), ids[-1]))
    refused = run(many, "daemon", "restore", snapshot, fail=True)
    assert ids[-1] in refused and not list((many / "data").iterdir()), refused
    with closing(sqlite3.connect(snapshot)) as db, db:
        db.execute("UPDATE workspaces SET cwd=? WHERE id=?", (str(parent / ids[-1]), ids[-1]))
    report = run(many, "daemon", "restore", snapshot)
    assert report["missingManagedWorktreeCount"] == len(ids), report
    assert len(set(report["missingManagedWorktrees"])) == 128
    assert set(report["missingManagedWorktrees"]) <= set(ids)
    run(many, "daemon", "start", "--listen", "127.0.0.1:0")
    try:
        assert run(many, "workspace", "inspect", workspace["id"])["cwd"] == str(project)
    finally:
        run(many, "daemon", "stop")
    print("PASS: all 1,100 managed registrations checked; bounded diagnostics and recovery.")
