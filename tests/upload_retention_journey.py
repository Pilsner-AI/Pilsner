#!/usr/bin/env python3
"""Exercise offline upload retention after real loopback upload publication."""

import base64
from contextlib import closing
from datetime import datetime, timezone
import fcntl
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import struct
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from hub_login_journey import check_no_secrets
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC",
    validate=True,
)


def begin_upload(wire, name):
    ident = str(uuid4())
    request = ident.encode("ascii")
    prefix = bytes([len(request)]) + request
    modified = datetime.now(timezone.utc).isoformat()
    wire.send("file.upload.request", requestId=ident, fileName=name,
              mimeType="image/png", size=len(PNG), modifiedAt=modified)
    metadata = json.dumps({
        "fileName": name, "mime": "image/png", "encoding": "binary",
        "size": len(PNG), "modifiedAt": modified,
    }).encode("utf-8")
    wire._send(2, b"\x10" + prefix + struct.pack("!H", len(metadata)) + metadata)
    return ident, prefix


def upload(wire, name, other=None):
    ident, prefix = begin_upload(wire, name)
    if other is not None:
        wire.send("ping", requestId="begin-barrier")
        wire.receive("pong", "begin-barrier")
        other.send("file.upload.cancel", requestId=ident)
        other.send("ping", requestId="cancel-barrier")
        other.receive("pong", "cancel-barrier")
    wire._send(2, b"\x11" + prefix + PNG)
    wire._send(2, b"\x12" + prefix)
    reply = wire.receive("file.upload.response", ident, timeout=15)
    assert reply.get("file") and reply.get("error") is None, "Synthetic upload did not publish"
    return reply["file"]


def exercise(binary, root):
    home, workspace = root / "private-home", root / "checkout"
    home.mkdir(mode=0o700)
    workspace.mkdir(mode=0o700)
    db_path = home / "data/pilsner.db"
    lock_path = home / "runtime/host.lock"
    env = {
        "HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
        "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
    }
    config = home / "config.json"
    config.touch(mode=0o600)
    config.write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {"command": "/bin/false", "probe": False},
        },
    }))
    private = [str(home)]
    command = ("daemon", "uploads")

    def cli(*words, fail=False, selected=home, extra=None, redact=False):
        result = subprocess.run(
            [binary, "--home", selected, "--json", *words],
            cwd=workspace, env=env | (extra or {}), stdin=subprocess.DEVNULL,
            capture_output=True, timeout=40,
        )
        if redact:
            check_no_secrets(result.stdout + result.stderr, private)
        assert (result.returncode == 0) != fail, f"Unexpected CLI result for {words!r}"
        if fail:
            assert not result.stdout and result.stderr, "Expected only a refusal diagnostic"
            return
        assert not result.stderr, "Unexpected CLI stderr"
        return json.loads(result.stdout)

    def retention(*flags, **opts):
        return cli(*command, *flags, redact=True, **opts)

    def report(result, *, dry, total, protected, eligible, removed):
        expected = {
            "dryRun": dry, "totalCount": total, "totalBytes": total * len(PNG),
            "protectedCount": protected, "eligibleCount": eligible,
            "eligibleBytes": eligible * len(PNG), "removedCount": removed,
            "removedBytes": removed * len(PNG),
        }
        for key, value in expected.items():
            assert result.get(key) == value, f"Invalid retention count: {key}"

    def inventory():
        # Record contents and mtimes without recording or printing private paths.
        store = home / "uploads"
        return {
            file.relative_to(store): (file.stat().st_mtime_ns, hashlib.sha256(file.read_bytes()).digest())
            for file in store.glob("*/*") if file.is_file()
        }

    def stored():
        return {label for label, desc in uploads.items() if Path(desc["path"]).parent.exists()}

    empty = root / "empty"
    empty.mkdir(mode=0o700)
    retention(fail=True, selected=empty)
    assert not list(empty.iterdir()), "Missing source caused writes"
    missing = root / "missing"
    retention(fail=True, selected=missing)
    assert not missing.exists(), "Retention initialized a missing home"

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        wid = cli("workspace", "create", workspace)["id"]
        agents = {}
        for name in ("active", "archived", "queued", "backup"):
            agents[name] = cli("rpc", "agent.create", json.dumps({
                "workspaceId": wid, "provider": "codex", "title": name,
            }))["id"]
        cli("agent", "archive", agents["archived"])
        token = (home / "runtime/local-credential").read_text().strip()
        private.append(token)
        labels = ("active", "archived", "queued", "backup", "old", "ten-day", "fresh")
        with Wire(endpoint["listen"], token, str(uuid4())) as wire:
            assert wire.server_info["features"]["fileUploadCancel"]
            pending = [begin_upload(wire, "canceled.png") for _ in range(4)]
            for ident, prefix in pending:
                wire._send(2, b"\x11" + prefix + PNG)
                wire.send("file.upload.cancel", requestId=ident)
            with Wire(endpoint["listen"], token, str(uuid4())) as other:
                uploads = {label: upload(wire, f"private-fixture-{label}.png", other if label == "active" else None)
                           for label in labels}
            for _, prefix in pending:
                wire._send(2, b"\x12" + prefix)
            wire.send("ping", requestId="late-frame-barrier")
            wire.receive("pong", "late-frame-barrier", reject_unexpected=("file.upload.response",))
        private.extend(field for desc in uploads.values()
                       for field in (desc["id"], desc["fileName"], desc["path"]))
        for desc in uploads.values():
            path = Path(desc["path"])
            assert path.read_bytes() == PNG
            assert (path.parent / ".upload.json").is_file()

        live_files = inventory()
        with lock_path.open("rb") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                pass
            else:
                raise AssertionError("The running daemon did not hold runtime/host.lock")
        retention(fail=True)
        retention("--prune", fail=True)
        assert inventory() == live_files, "A live retention attempt changed the upload store"

    # Use the same stored descriptor shapes as the turn and queue writers.
    with closing(sqlite3.connect(db_path)) as db, db:
        for label in ("active", "archived", "backup"):
            desc = {key: value for key, value in uploads[label].items() if key != "type"}
            payload = {"text": "Synthetic fixture", "images": [desc], "imageCount": 1}
            db.execute("INSERT INTO timeline(agent_id,seq,kind,data) VALUES(?,1,'user_message',?)",
                       (agents[label], json.dumps(payload)))
        desc = {**uploads["queued"], "role": "image"}
        db.execute("INSERT INTO queue(id,agent_id,prompt,held,attachments) VALUES(?,?,?,1,?)",
                   ("fixture-queue", agents["queued"], "Synthetic queued prompt", json.dumps([desc])))

    backup = Path(cli("daemon", "backup")["path"])
    assert backup.parent == home / "backups" and backup.is_file()
    backup_digest = hashlib.sha256(backup.read_bytes()).digest()
    with closing(sqlite3.connect(db_path)) as db, db:
        changed = db.execute("DELETE FROM timeline WHERE agent_id=?", (agents["backup"],))
        assert changed.rowcount == 1

    now = time.time()
    for label, desc in uploads.items():
        path = Path(desc["path"])
        days = 10 if label == "ten-day" else 0 if label == "fresh" else 60
        timestamp = now - days * 86_400
        for entry in (path, path.parent / ".upload.json", path.parent):
            os.utime(entry, (timestamp, timestamp))

    original = inventory()
    db_digest = hashlib.sha256(db_path.read_bytes()).digest()
    for words in [
        (*command, "--older-than-days", "0"), (*command, "--older-than-days", "36501"),
        (*command, "--older-than-days", "bad"), ("--host", "ws://127.0.0.1:1/ws", *command),
    ]:
        cli(*words, fail=True, redact=True)
    for binding in ("PILSNER_AGENT_ID", "PILSNER_WORKSPACE_ID"):
        retention(fail=True, extra={binding: agents["active"] if binding.endswith("AGENT_ID") else wid})
    with lock_path.open("rb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        retention("--prune", fail=True)
    assert inventory() == original

    report(retention(), dry=True, total=7, protected=4, eligible=1, removed=0)
    assert inventory() == original, "Default dry run changed upload bytes or mtimes"
    assert hashlib.sha256(db_path.read_bytes()).digest() == db_digest
    report(retention("--older-than-days", "1"), dry=True, total=7, protected=4, eligible=2, removed=0)
    assert inventory() == original

    # A damaged or redirected local snapshot must not silently lose its protection.
    invalid = backup.with_name("unreadable-snapshot.db")
    invalid.write_bytes(b"not a host database")
    retention("--prune", fail=True)
    assert inventory() == original and invalid.read_bytes() == b"not a host database"
    invalid.unlink()
    invalid.symlink_to(backup)
    retention("--prune", fail=True)
    assert inventory() == original and invalid.is_symlink()
    invalid.unlink()

    report(retention("--prune"), dry=False, total=7, protected=4, eligible=1, removed=1)
    assert stored() == set(labels) - {"old"}, "Default pruning removed protected or recent content"
    report(retention("--prune"), dry=False, total=6, protected=4, eligible=0, removed=0)
    report(retention("--older-than-days", "1", "--prune"),
           dry=False, total=6, protected=4, eligible=1, removed=1)
    assert stored() == set(labels) - {"old", "ten-day"}
    for file, state in inventory().items():
        assert state == original[file], "Retention changed a surviving upload"
    assert hashlib.sha256(backup.read_bytes()).digest() == backup_digest, "Retention modified the backup"
    assert hashlib.sha256(db_path.read_bytes()).digest() == db_digest, "Retention modified the live DB"
    check_no_secrets(host.log.read_bytes(), private[1:2])
    print("PASS: upload retention dry run, private receipts, host lock, backup references and repeatable pruning")


if __name__ == "__main__":
    if len(sys.argv) != 2 or not sys.platform.startswith("linux"):
        sys.exit(f"usage on Linux: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-upload-retention-") as temp:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(temp).resolve())
