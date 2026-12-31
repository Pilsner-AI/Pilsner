#!/usr/bin/env python3
"""Exercise the typed folder API on a disposable owner-only Rust host."""
import json
import os
from pathlib import Path
import sys
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


def invoke(wire, kind, *, denied=False, **params):
    rid = uuid4().hex
    wire.send("workspace.folder.request", requestId=rid, operation={"kind": kind, **params})
    if denied:
        return wire.receive("error", rid, timeout=10)
    return wire.receive("workspace.folder.response", rid, timeout=10)["result"]


def exercise(binary, root):
    home, folder, neighbor, registered = (root / name for name in ("host", "folder", "neighbor", "registered"))
    for path in (home, folder, neighbor, registered):
        path.mkdir(mode=0o700)
    (registered / "child").mkdir()
    (folder / "child").mkdir()
    (folder / "child/hello.txt").write_text("read from folder")
    (neighbor / "private.txt").write_text("not in folder")
    (folder / "escape").symlink_to(neighbor, target_is_directory=True)
    password = root / "password"
    password.touch(mode=0o600)
    password.write_text("folder-fixture-password\n")
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(password),
        "providers": {name: {"disabled": True, "probe": False} for name in
                      ("claude", "copilot", "codex", "omp", "opencode", "pi")},
    }))
    env = {"HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8", "PATH": os.defpath}

    def owner(record):
        token = (home / "runtime/local-credential").read_text().strip()
        return Wire(record["listen"], token, uuid4().hex)

    def rpc(wire, action, *, denied=False, **args):
        request = uuid4().hex
        wire.send("pilsner.request", requestId=request, action=action, args=args)
        if denied:
            return wire.receive("error", request)
        return wire.receive("pilsner.response", request)["result"]

    with FixtureHost(binary, home, env) as host:
        record = host.start()
        with Wire(record["listen"], None, uuid4().hex,
                  auth={"kind": "password", "password": password.read_text().strip()}) as reader:
            assert not reader.server_info["features"].get("pilsnerFolderWorkspaces")
            invoke(reader, "list", archived=False, denied=True)
        with owner(record) as wire:
            assert wire.server_info["features"]["pilsnerFolderWorkspaces"] is True
            project = rpc(wire, "project.create", cwd=str(registered))
            for refused in (root, home, home / "data", registered, registered / "child"):
                invoke(wire, "create", cwd=str(refused), key=str(uuid4()), denied=True)
            key = str(uuid4())
            made = invoke(wire, "create", cwd=str(folder), key=key)["workspace"]
            binding = {"workspaceId": made["id"]}
            assert "projectId" not in made and made["cwd"] == str(folder)
            assert invoke(wire, "create", cwd=str(folder), key=key)["workspace"] == made
            invoke(wire, "create", cwd=str(neighbor), key=key, denied=True)
            invoke(wire, "create", cwd=str(folder / "child"), key=str(uuid4()), denied=True)
            for action in ("project.create", "workspace.create"):
                for overlapping in (folder, folder / "child"):
                    assert "overlaps a folder workspace" in rpc(
                        wire, action, cwd=str(overlapping), denied=True)["error"]
            assert rpc(wire, "project.list") == [project]
            assert invoke(wire, "files", path=".", **binding)["entries"] == [
                {"name": "child", "kind": "directory"}, {"name": "escape", "kind": "symlink"}]
            assert invoke(wire, "read", path="child/hello.txt", **binding)["text"] == "read from folder"
            for path in ("../neighbor/private.txt", "escape/private.txt", str(neighbor / "private.txt")):
                invoke(wire, "read", path=path, denied=True, **binding)
            renamed = invoke(wire, "rename", title="Renamed folder", **binding)["workspace"]
            assert renamed["name"] == "Renamed folder"
            archived = invoke(wire, "archive", **binding)["workspace"]
            assert archived["archived"] and archived["archivedAt"]
            invoke(wire, "files", path=".", denied=True, **binding)
        assert (folder / "child/hello.txt").read_text() == "read from folder"
        moved = root / "original"
        folder.rename(moved)
        folder.mkdir()
        restored_record = host.restart()
        assert restored_record["serverId"] == record["serverId"]
        with owner(restored_record) as wire:
            assert invoke(wire, "list", archived=True)["workspaces"] == [archived]
            invoke(wire, "restore", denied=True, **binding)
            folder.rmdir()
            moved.rename(folder)
            restored = invoke(wire, "restore", **binding)["workspace"]
            assert restored == renamed
            assert invoke(wire, "list", archived=False)["workspaces"] == [restored]
            assert invoke(wire, "read", path="child/hello.txt", **binding)["text"] == "read from folder"
        assert (neighbor / "private.txt").read_text() == "not in folder"
    print("PASS: typed owner-only folder lifecycle, persistence, exact read scope and replacement refusal")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="folder-workspace-") as temp:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(temp).resolve())
