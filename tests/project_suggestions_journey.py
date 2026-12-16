#!/usr/bin/env python3
"""Check the pinned project suggestions wire path with a synthetic Codex snapshot."""
import datetime
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import uuid

binary = Path(sys.argv[1]).resolve()
wire = Path(__file__).with_name("home_recovery_wire.mjs").resolve()

with tempfile.TemporaryDirectory(prefix="project-suggestions-") as folder:
    root = Path(folder).resolve()
    home = root / "pilsner"
    home.mkdir(mode=0o700)
    env = {k: v for k, v in os.environ.items() if k in {"PATH", "LANG", "TMPDIR"}}
    env.update(HOME=str(root), GIT_CONFIG_NOSYSTEM="1")

    def run(*args):
        result = subprocess.run(
            [binary, "--home", home, "--json", *args],
            env=env, capture_output=True, text=True, timeout=120, check=True,
        )
        return json.loads(result.stdout)

    def git(cwd, *args):
        subprocess.run(["git", "-c", "user.name=Fixture", "-c",
                        "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false",
                        *args], cwd=cwd, env=env, capture_output=True, check=True, timeout=15)

    def request(**fields):
        return json.loads(subprocess.check_output(
            ["node", wire, home], env=env, text=True, timeout=25,
            input=json.dumps({"request": {
                "type": "project.suggestions.request", "requestId": str(uuid.uuid4()), **fields
            }}),
        ))

    def repository(name):
        path = root / name
        path.mkdir()
        git(path, "init", "-b", "main")
        git(path, "commit", "--allow-empty", "-m", "Fixture")
        return path

    already = repository("registered")
    checkout = repository("candidate")
    worktree = root / "linked"
    git(checkout, "worktree", "add", "-b", "second", str(worktree))
    child = checkout / "src"
    child.mkdir()
    non_git = root / "plain"
    non_git.mkdir()
    db_path = root / "fixture#threads.sqlite"
    now = int(datetime.datetime.now(datetime.timezone.utc).timestamp()) * 1000
    with sqlite3.connect(db_path) as db:
        db.executescript("""
            CREATE TABLE threads(id TEXT PRIMARY KEY, cwd TEXT, source TEXT,
                updated_at_ms INTEGER, title TEXT, rollout_path TEXT);
            CREATE INDEX idx_threads_updated_at_ms ON threads(updated_at_ms DESC,id DESC);
        """)
        db.executemany("INSERT INTO threads VALUES (?,?,?,?,?,?)", [
            (str(i), str(cwd), source, stamp, "private fixture title", "never opened")
            for i, (cwd, source, stamp) in enumerate([
                (child, "cli", now), (worktree, "vscode", now - 5_000),
                (non_git, "cli", now - 10_000), (already, "cli", now + 5000),
                (root, "cli", now), (home, "cli", now), (root / "gone", "cli", now),
                (checkout, "exec", now), (checkout, "cli", now - 31 * 86400 * 1000),
            ])
        ])
    before = db_path.read_bytes()
    (home / "config.json").write_text(json.dumps({"listen": "127.0.0.1:0"}))
    started = False
    try:
        run("daemon", "start")
        started = True
        assert request()["code"] == "project_suggestions_unconfigured"
        run("workspace", "create", str(already))
        config = home / "data/project-suggestion-sources.json"
        config.write_text(json.dumps({"version": 1, "codexThreadsDb": str(db_path)}))
        result = request()
        assert result["providerErrors"] == [], result
        assert [(p["rootPath"], p["sessionCount"]) for p in result["suggestions"]] == [
            (str(checkout), 2), (str(non_git), 1)
        ], result
        assert result["suggestions"][0]["providerIds"] == ["codex"], result
        assert result["suggestions"][0]["displayName"] == "candidate", result
        assert "private fixture title" not in json.dumps(result)
        assert request(providers=["claude"])["suggestions"] == []
        assert len(request(providers=["codex"], limit=1)["suggestions"]) == 1
        since = datetime.datetime.fromtimestamp((now - 1000) / 1000, datetime.timezone.utc)
        assert request(since=since.isoformat())["suggestions"][0]["sessionCount"] == 1
        assert request(since="private invalid input")["code"] == "invalid_since"
        assert request(limit=101)["code"] == "invalid_request"
        assert db_path.read_bytes() == before
        assert not list(root.glob("fixture#threads.sqlite-*"))
        config.write_text(json.dumps({"version": 1, "codexThreadsDb": str(root / "absent-db")}))
        errors = request()["providerErrors"]
        assert errors == [{"provider": "codex", "message": "Configured Codex thread snapshot could not be read"}]
    finally:
        if started:
            run("daemon", "stop")
print("project suggestions: synthetic snapshot, Git roots, project exclusion, filters and error privacy passed")
