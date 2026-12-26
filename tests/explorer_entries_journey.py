#!/usr/bin/env python3
"""Verify file explorer mutations over a real loopback WebSocket."""

import argparse
import base64
import json
import os
from pathlib import Path
import subprocess
import tempfile

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

BINARY = b"\x00\xffsynthetic-private-content\x80"
OUTSIDE_NAME = "synthetic-private-outside"
RESULT_FIELDS = {"create": "path", "rename": "renamedPath", "duplicate": "duplicatedPath"}


class Entries:
    def __init__(self, wire, workspace, token):
        self.wire = wire
        self.workspace = str(workspace)
        self.request = 0
        self.private = [
            token, OUTSIDE_NAME, "synthetic-private-content", base64.b64encode(BINARY).decode("ascii"),
        ]

    def call(self, action, result=None, *, denied=False, **fields):
        self.request += 1
        request = f"entry-{self.request}"
        method = f"fs.entry.{action}"
        # Create has its own "kind" field, which collides with Wire.send's parameter.
        self.wire._send_json({"type": "session", "message": {
            "type": f"{method}.request", "requestId": request, "cwd": self.workspace, **fields,
        }})
        payload = self.wire.receive(f"{method}.response", request, timeout=15)
        assert not any(marker in json.dumps(payload) for marker in self.private), (action, fields)
        expected = {"requestId": request, "cwd": self.workspace, "success": not denied, "error": None}
        if action == "create":
            expected["parentPath"] = fields["parentPath"]
        else:
            expected["path"] = fields["path"]
        if action in RESULT_FIELDS:
            expected[RESULT_FIELDS[action]] = result
        if denied:
            assert isinstance(payload.get("error"), str) and payload["error"].strip(), payload
            expected["error"] = payload["error"]
        assert payload == expected, (action, fields, payload)


def file_flow(entries, workspace):
    call = entries.call
    call("create", "notes.txt", parentPath=".", name="notes.txt", kind="file")
    notes = workspace / "notes.txt"
    assert notes.read_bytes() == b""
    notes.write_bytes(BINARY)
    call("create", denied=True, parentPath=".", name="notes.txt", kind="file")
    assert notes.read_bytes() == BINARY

    occupied = workspace / "occupied.txt"
    occupied.write_bytes(b"keep existing file")
    call("rename", denied=True, path="notes.txt", name="occupied.txt")
    assert notes.read_bytes() == BINARY and occupied.read_bytes() == b"keep existing file"
    call("rename", ".draft", path="notes.txt", name=".draft")
    assert not notes.exists() and (workspace / ".draft").read_bytes() == BINARY
    call("duplicate", ".draft copy", path=".draft")
    assert (workspace / ".draft copy").read_bytes() == BINARY
    call("delete", path=".draft copy")
    assert not (workspace / ".draft copy").exists() and (workspace / ".draft").read_bytes() == BINARY


def directory_flow(entries, workspace, outside, home):
    call = entries.call
    call("create", "folder.name", parentPath=".", name="folder.name", kind="directory")
    call("create", "folder.name/nested", parentPath="folder.name", name="nested", kind="directory")
    call("create", "folder.name/nested/payload.bin", parentPath="folder.name/nested",
         name="payload.bin", kind="file")
    call("create", "folder.name/.hidden", parentPath="folder.name", name=".hidden", kind="file")
    folder = workspace / "folder.name"
    (folder / "nested/payload.bin").write_bytes(BINARY)
    (folder / ".hidden").write_bytes(b"dotfile contents")

    def content(relative):
        target = workspace / relative
        assert {str(path.relative_to(target)) for path in target.rglob("*")} == {
            "nested", "nested/payload.bin", ".hidden",
        }
        assert (target / "nested/payload.bin").read_bytes() == BINARY
        assert (target / ".hidden").read_bytes() == b"dotfile contents"

    call("duplicate", "folder.name copy", path="folder.name")
    content("folder.name copy")
    (workspace / "folder.name copy/.hidden").write_bytes(b"keep first copy")
    call("duplicate", "folder.name copy 2", path="folder.name")
    content("folder.name copy 2")
    assert (workspace / "folder.name copy/.hidden").read_bytes() == b"keep first copy"
    call("rename", "renamed.name", path="folder.name copy 2", name="renamed.name")
    assert not (workspace / "folder.name copy 2").exists()
    content("renamed.name")
    trash = home / "workspace-trash"
    call("delete", path="renamed.name", denied=True)
    content("renamed.name")
    assert not trash.exists()
    call("delete", path="renamed.name", confirmedDirectory=True)
    assert not (workspace / "renamed.name").exists()
    receipt, = trash.glob(".pilsner-remove-*/original.json")
    assert json.loads(receipt.read_bytes()) == {"workspace": str(workspace), "path": "renamed.name"}
    assert receipt.stat().st_mode & 0o077 == 0
    content(receipt.parent / "tree")
    content("folder.name")

    git = workspace / ".git"
    git.mkdir()
    (git / "keep").write_bytes(b"metadata must survive")
    symlink = workspace / "outside-link"
    symlink.symlink_to(outside, target_is_directory=True)
    nested = folder / "nested/link"
    nested.symlink_to(outside / "keep")
    for action, fields in [
        ("rename", {"path": ".", "name": "moved-root"}),
        ("duplicate", {"path": "."}),
        ("delete", {"path": ".", "confirmedDirectory": True}),
        ("create", {"parentPath": ".git", "name": "new", "kind": "file"}),
        ("rename", {"path": ".git/keep", "name": "changed"}),
        ("duplicate", {"path": ".git"}),
        ("delete", {"path": ".git", "confirmedDirectory": True}),
        ("create", {"parentPath": "outside-link", "name": "new", "kind": "file"}),
        ("rename", {"path": "outside-link", "name": "moved-link"}),
        ("duplicate", {"path": "outside-link"}),
        ("delete", {"path": "outside-link", "confirmedDirectory": True}),
        ("delete", {"path": "folder.name", "confirmedDirectory": True}),
        ("duplicate", {"path": "folder.name"}),
    ]:
        call(action, denied=True, **fields)
        assert workspace.is_dir() and not (workspace.parent / "moved-root").exists()
        assert (git / "keep").read_bytes() == b"metadata must survive"
        assert sorted(path.name for path in git.iterdir()) == ["keep"]
        assert symlink.is_symlink() and symlink.readlink() == outside
        assert nested.is_symlink() and nested.readlink() == outside / "keep"
        assert sorted(path.name for path in outside.iterdir()) == ["keep"]
        assert (outside / "keep").read_bytes() == BINARY
        assert (folder / "nested/payload.bin").read_bytes() == BINARY
        assert (folder / ".hidden").read_bytes() == b"dotfile contents"
        assert sorted(path.name for path in workspace.iterdir()) == [
            ".draft", ".git", "folder.name", "folder.name copy", "occupied.txt", "outside-link",
        ]


def nested_workspace_flow(entries, workspace, cli):
    container = workspace / "protected-parent"
    nested = container / "checkout"
    nested.mkdir(parents=True)
    (container / "parent.txt").write_bytes(b"parent contents")
    (nested / "child.bin").write_bytes(BINARY)
    workspace_id = cli("workspace", "create", nested)["id"]

    for archived in (False, True):
        if archived:
            cli("workspace", "archive", workspace_id)
        assert cli("workspace", "inspect", workspace_id)["archived"] is archived
        for action, fields in [
            ("duplicate", {}),
            ("rename", {"name": "moved-parent"}),
            ("delete", {"confirmedDirectory": True}),
        ]:
            entries.call(action, denied=True, path="protected-parent", **fields)
            assert not (workspace / "protected-parent copy").exists()
            assert not (workspace / "moved-parent").exists()
            assert (container / "parent.txt").read_bytes() == b"parent contents"
            assert (nested / "child.bin").read_bytes() == BINARY


def exercise(binary, root, files_only):
    home, workspace, outside = root / "home", root / "workspace", root / OUTSIDE_NAME
    for directory in (home, workspace, outside):
        directory.mkdir(mode=0o700)
    (outside / "keep").write_bytes(BINARY)
    settings = home / "config.json"
    settings.write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {provider: {"disabled": True}
                      for provider in ("claude", "codex", "copilot", "opencode", "pi", "omp")},
    }), encoding="utf-8")
    settings.chmod(0o600)
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1", "TOKIO_WORKER_THREADS": "2"}

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args],
                                env=env, cwd=workspace, capture_output=True, text=True, timeout=60)
        assert result.returncode == 0, result
        return json.loads(result.stdout)

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        assert cli("workspace", "create", workspace)["id"]
        token = (home / "runtime/local-credential").read_text().strip()
        with Wire(endpoint["listen"], token, "explorer-entries-fixture") as wire:
            entries = Entries(wire, workspace, token)
            file_flow(entries, workspace)
            if not files_only:
                directory_flow(entries, workspace, outside, home)
                nested_workspace_flow(entries, workspace, cli)
    assert token not in daemon.log.read_text(encoding="utf-8")
    print("PASS: explorer file entry responses" if files_only else
          "PASS: explorer file and directory entry responses, collision safety, and path boundaries")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--files-only", action="store_true", help="check the pre-directory file flow")
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-explorer-") as directory:
        exercise(options.binary.resolve(strict=True), Path(directory).resolve(), options.files_only)
