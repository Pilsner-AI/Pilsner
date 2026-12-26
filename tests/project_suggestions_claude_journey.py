#!/usr/bin/env python3
"""Exercise project suggestions with a synthetic, explicitly selected Claude profile."""
import datetime
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from uuid import uuid4


def exercise(binary, root):
    home = root / "pilsner"
    home.mkdir(mode=0o700)
    profile = root / "claude-fixture"
    project = profile / "projects" / "encoded"
    project.mkdir(parents=True)
    environment = {"PATH": os.environ["PATH"], "HOME": str(root), "TMPDIR": str(root),
                   "LANG": "C.UTF-8", "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1",
                   "CLAUDE_CONFIG_DIR": str(profile)}
    wire = Path(__file__).with_name("home_recovery_wire.mjs")
    private = "synthetic-transcript-text-never-returned"
    now = int(time.time())

    def cli(*args):
        return json.loads(subprocess.check_output([binary, "--home", home, "--json", *args],
                                                  env=environment, text=True, timeout=120))

    def request(**fields):
        output = subprocess.check_output(["node", wire, home], env=environment,
                                         input=json.dumps({"request": {
                                             "type": "project.suggestions.request",
                                             "requestId": str(uuid4()), **fields}}),
                                         text=True, timeout=35)
        assert private not in output and str(profile) not in output
        return json.loads(output)

    def git(cwd, *args):
        subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                        "-c", "commit.gpgsign=false", *args], cwd=cwd, env=environment,
                       capture_output=True, check=True, timeout=30)

    def session(filename, cwd, identifier, stamp, *, location=project):
        path = location / (filename + ".jsonl")
        raw = json.dumps({"type": "user", "cwd": str(cwd), "sessionId": identifier,
                          "message": {"role": "user", "content": private}})
        path.write_text("bad-line\n" + raw + "\n")
        os.utime(path, (stamp, stamp))
        return path

    repository, scratch, linked = (root / name for name in ("repository", "scratch", "linked"))
    repository.mkdir()
    scratch.mkdir()
    git(repository, "init", "-b", "main")
    git(repository, "commit", "--allow-empty", "-m", "Fixture")
    git(repository, "worktree", "add", "-b", "linked", str(linked))
    subfolder = repository / "dependency"
    subfolder.mkdir()
    snapshot = session("root", repository, "one", now)
    before = snapshot.read_bytes()
    session("child", subfolder, "two", now - 1)
    session("linked", linked, "three", now - 2)
    session("duplicate", scratch, "one", now - 3)
    session("plain", scratch, "four", now - 4)
    session("old", scratch, "old", now - 31 * 86400)
    session("missing", root / "gone", "missing", now)
    session("invalid", home, "private", now)
    outside = session("outside", scratch, "outside", now, location=root)
    (project / "redirect.jsonl").symlink_to(outside)
    (profile / "projects/symlinked").symlink_to(root, target_is_directory=True)
    (home / "config.json").write_text('{"listen":"127.0.0.1:0"}')

    try:
        started = cli("daemon", "start", "--timeout", "90")
        assert started["pid"] > 1
        response = request()
        assert response["providerErrors"] == [], response
        assert [(p["rootPath"], p["sessionCount"], p["providerIds"]) for p in response["suggestions"]] == [
            (str(repository), 3, ["claude"]), (str(scratch), 1, ["claude"]),
        ], response
        assert request(providers=["codex", "missing-acp"])["suggestions"] == []
        since = datetime.datetime.fromtimestamp(now - 1, datetime.timezone.utc).isoformat()
        assert request(since=since, providers=["claude"])["suggestions"][0]["sessionCount"] == 2
        cli("workspace", "create", str(repository))
        assert [p["rootPath"] for p in request()["suggestions"]] == [str(scratch)]
        config = home / "data/project-suggestion-sources.json"
        config.write_text(json.dumps({"version": 1, "codexThreadsDb": str(root / "missing-db")}))
        mixed = request()
        assert [p["rootPath"] for p in mixed["suggestions"]] == [str(scratch)]
        assert [err["provider"] for err in mixed["providerErrors"]] == ["codex"]
        assert snapshot.read_bytes() == before
        profile.rename(root / "renamed-claude-fixture")
        failed = request(providers=["claude"])
        assert failed["suggestions"] == [] and [err["provider"] for err in failed["providerErrors"]] == ["claude"]
    finally:
        if (home / "runtime/endpoint.json").exists():
            cli("daemon", "stop", "--timeout", "60")
    print("PASS: explicit Claude suggestions, metadata privacy, Git roots, deduplication, and provider isolation")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="project-suggestions-claude-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
