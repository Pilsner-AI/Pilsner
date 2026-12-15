#!/usr/bin/env python3
"""Exercise workspace annotations with the real CLI and a disposable Linux daemon."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def exercise(binary: Path, root: Path) -> None:
    home = root / "home"
    home.mkdir(mode=0o700)
    checkout = root / "Shared directory"
    checkout.mkdir()
    (home / "config.json").write_text(
        json.dumps({"listen": "127.0.0.1:0", "providers": {}}), encoding="utf-8"
    )
    env = {
        key: value
        for key, value in os.environ.items()
        if key in {"PATH", "LANG", "TMPDIR"}
    }
    env.update(HOME=str(root), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

    def cli(*args, fail=False):
        result = subprocess.run(
            [binary, "--home", home, "--json", *args],
            env=env,
            capture_output=True,
            text=True,
            timeout=20,
        )
        if fail:
            assert result.returncode != 0 and result.stderr.strip(), (
                args,
                result.returncode,
                result.stdout,
                result.stderr,
            )
            return None
        assert result.returncode == 0, (args, result.stderr)
        return json.loads(result.stdout)

    def inspect(workspace_id):
        return cli("workspace", "inspect", workspace_id)

    def annotation(workspace_id, *, name, title=None, pinned_at=None):
        record = inspect(workspace_id)
        assert record["id"] == workspace_id, record
        assert record["cwd"] == str(checkout), record
        assert record["name"] == name, record
        assert record.get("title") == title, record
        assert record.get("pinnedAt") == pinned_at, record
        return record

    endpoint = home / "runtime/endpoint.json"
    started = False
    try:
        boot = cli("daemon", "start")
        started = True
        first_create = ("--key", "annotation-first", "workspace", "create", checkout)
        first = cli(*first_create)["id"]
        second = cli("--key", "annotation-second", "workspace", "create", checkout)["id"]
        assert first != second
        project = inspect(first)["projectId"]
        assert inspect(second)["projectId"] == project
        assert cli("project", "rename", project, "  Working title  ") == {
            "projectId": project,
            "name": "Working title",
        }
        for args in [(), ("",), ("   ",), ("Title", "--reset")]:
            cli("project", "rename", project, *args, fail=True)
        cli("project", "rename", "unknown", "Ignored", fail=True)
        assert cli("project", "create", checkout)["name"] == "Working title"
        separate = root / "Out of tree"
        separate.mkdir()
        projects = cli("project", "list")
        before = cli("workspace", "list")
        grouped = ("--key", "explicit-project", "workspace", "create", separate, "--project")
        for invalid in ("", " ", "missing", project[:10]):
            cli(*grouped, invalid, fail=True)
        assert cli("project", "list") == projects
        assert cli("workspace", "list") == before
        selected = cli(*grouped, project)
        assert selected["projectId"] == project and selected["cwd"] == str(separate)
        assert cli(*grouped, project) == selected
        assert cli("project", "list") == projects
        # A conflicting receipt must roll back the automatic parent registration.
        cli("--key", "explicit-project", "workspace", "create", separate, fail=True)
        assert cli("project", "list") == projects
        subprocess.run(["git", "init", "--quiet", checkout], env=env, check=True)
        cli("--key", "refresh-project", "workspace", "create", checkout, "--project", project)
        refreshed = cli("project", "list")
        assert len(refreshed) == 1 and refreshed[0]["kind"] == "git", refreshed
        assert refreshed[0]["name"] == "Working title"
        annotation(first, name=checkout.name)
        untouched = annotation(second, name=checkout.name)

        title = "Release notes"
        assert cli("workspace", "rename", first, title) == {
            "workspaceId": first,
            "title": title,
        }
        pin = cli("workspace", "pin", first)
        assert pin["workspaceId"] == first, pin
        pinned_at = pin["pinnedAt"]
        assert isinstance(pinned_at, str) and pinned_at, pin
        renamed = annotation(first, name=title, title=title, pinned_at=pinned_at)
        assert inspect(second) == untouched

        # Replaying creation must identify the same workspace and leave its edits intact.
        assert cli(*first_create)["id"] == first
        assert inspect(first) == renamed

        missing = "ws_00000000000000000000000000000000"
        for invalid in [
            ("rename", first),
            ("rename", first, ""),
            ("rename", first, "   "),
            ("rename", first, title, "--reset"),
            ("rename", missing, title),
            ("rename", missing, "--reset"),
            ("pin", missing),
            ("unpin", missing),
        ]:
            cli("workspace", *invalid, fail=True)
        assert inspect(first) == renamed
        assert inspect(second) == untouched

        restarted = cli("daemon", "restart")
        assert restarted["serverId"] == boot["serverId"]
        assert cli("project", "list")[0]["name"] == "Working title"
        assert cli("project", "rename", project, "--reset") == {
            "projectId": project,
            "name": None,
        }
        assert cli("project", "list")[0]["name"] == checkout.name
        annotation(first, name=title, title=title, pinned_at=pinned_at)
        assert inspect(second) == untouched

        assert cli("workspace", "rename", first, "--reset") == {
            "workspaceId": first,
            "title": None,
        }
        annotation(first, name=checkout.name, pinned_at=pinned_at)
        assert cli("workspace", "unpin", first) == {
            "workspaceId": first,
            "pinnedAt": None,
        }
        annotation(first, name=checkout.name)
        assert inspect(second) == untouched

        cli("daemon", "restart")
        annotation(first, name=checkout.name)
        assert inspect(second) == untouched
        assert cli("project", "list")[0]["name"] == checkout.name
        print("PASS: project and workspace names, pinning, isolation, replay and persistence")
    finally:
        if started or endpoint.exists():
            cli("daemon", "stop")
            deadline = time.monotonic() + 5
            while endpoint.exists() and time.monotonic() < deadline:
                time.sleep(0.05)
            assert not endpoint.exists(), "fixture daemon did not stop"


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-annotations-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
