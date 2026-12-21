#!/usr/bin/env python3
"""Run frozen SDK project requests against a local host and synthetic GitHub tools."""

import argparse
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost


def exercise(binary, root, sdk):
    home, commands, source, occupied = (root / name for name in ("host", "bin", "source", "occupied"))
    for directory in (home, commands, source, occupied, home / "data"):
        directory.mkdir(mode=0o700)
    env = {
        "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
        "PATH": str(commands) + os.pathsep + os.environ.get("PATH", os.defpath),
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_ALLOW_PROTOCOL": "file", "GIT_TERMINAL_PROMPT": "0",
    }

    def run(*args, cwd=root):
        return subprocess.check_output(args, env=env, cwd=cwd, text=True, timeout=40).strip()

    git = shutil.which("git", path=os.defpath)
    assert git
    (source / "tracked.txt").write_text("fixture checkout\n")
    (occupied / "keep.txt").write_text("workspace data stays\n")
    run(git, "init", "-q", "-b", "main", cwd=source)
    run(git, "add", "tracked.txt", cwd=source)
    run(git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "Seed fixture", cwd=source)

    # Only the requested synthetic SSH remote can reach Git clone, and only as a local path.
    (commands / "git").write_text(f"#!{sys.executable}\n" + f"""
import os, subprocess, sys
from pathlib import Path
args = sys.argv[1:]
index = 0
while args[index:index+1] == ["-c"]:
    index += 2
if args[index:index+1] == ["clone"]:
    assert args[index:] == ["clone", "--", "git@github.com:fixture/catalog.git", "."], args
    with Path({str(root / 'clones.log')!r}).open("a") as log:
        log.write("clone\\n")
    remote = args[-2]
    os.environ["GIT_ALLOW_PROTOCOL"] = "file"
    subprocess.run([{git!r}, *args[:index], "-c", "protocol.file.allow=always",
                    "clone", "--", {str(source)!r}, "."], check=True)
    args = ["remote", "set-url", "origin", remote]
os.execv({git!r}, [{git!r}, *args])
""")
    (commands / "gh").write_text(f"#!{sys.executable}\n" + """
import json, sys
args = sys.argv[1:]
if args[:3] == ["config", "get", "git_protocol"]:
    print("ssh")
elif args[:2] in (["repo", "list"], ["search", "repos"]):
    listed = args[:2] == ["repo", "list"]
    if "signed-out" in args:
        print("gh auth login: private fixture diagnostic", file=sys.stderr)
        sys.exit(4)
    assert listed or args[-2:] == ["--", "catalog is:private"], args
    assert args[args.index("--limit") + 1] == ("20" if listed else "1"), args
    print(json.dumps([dict(id="R_catalog", name="catalog", nameWithOwner="fixture/catalog",
        description=None, isPrivate=True, updatedAt="2026-08-16T12:00:00Z")]))
else:
    raise AssertionError(args)
""")
    for command in commands.iterdir():
        command.chmod(0o700)

    now = datetime.now(timezone.utc).replace(microsecond=0)
    db_path = root / "suggestions.sqlite"
    with sqlite3.connect(db_path) as db:
        db.execute("""CREATE TABLE threads(id TEXT PRIMARY KEY, cwd TEXT, source TEXT,
                      updated_at_ms INTEGER, title TEXT, rollout_path TEXT)""")
        db.execute("CREATE INDEX idx_threads_updated_at_ms ON threads(updated_at_ms DESC,id DESC)")
        db.execute("INSERT INTO threads VALUES (?,?,?,?,?,?)", (
            "one", str(source), "cli", int(now.timestamp() * 1000),
            "private fixture transcript title", "never opened",
        ))
    db_before = db_path.read_bytes()

    (home / "data/project-suggestion-sources.json").write_text(json.dumps({
        "version": 1, "codexThreadsDb": str(db_path),
    }))
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "forge": {"allowNetwork": True, "gh": str(commands / "gh")},
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("codex", "claude", "copilot", "opencode", "pi", "omp")},
    }))

    def cli(*args):
        return json.loads(run(binary, "--home", home, "--json", *args))

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()["listen"]
        cli("workspace", "create", occupied)
        (project,) = cli("project", "ls")
        node = shutil.which("node")
        assert node, "Frozen SDK qualification requires Node"
        subprocess.run([
            node, Path(__file__).with_name("project_contract_codec.mjs"), *sdk,
            endpoint, root, project["projectId"], (now - timedelta(minutes=1)).isoformat(),
            now.isoformat(timespec="milliseconds").replace("+00:00", "Z"),
        ], env=env | {"PROJECT_FIXTURE_CREDENTIAL": (home / "runtime/local-credential").read_text().strip()},
            cwd=root, check=True, timeout=180)
        (remaining,) = cli("project", "ls")
        assert remaining["projectId"] == project["projectId"]
        assert (occupied / "keep.txt").read_text() == "workspace data stays\n"
        assert (root / "clones.log").read_text().splitlines() == ["clone", "clone"]
        assert db_path.read_bytes() == db_before
        assert not list(root.glob("suggestions.sqlite-*"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("workspace_with_deps", type=Path)
    parser.add_argument("paseo_0_20_1", type=Path)
    parser.add_argument("paseo_main", type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="project-contract-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), [
            path.resolve(strict=True) for path in
            (args.workspace_with_deps, args.paseo_0_20_1, args.paseo_main)
        ])
