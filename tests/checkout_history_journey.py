#!/usr/bin/env python3
"""Exercise checkout commit history and file diffs over a loopback WebSocket."""

import argparse
from datetime import datetime
import json
import os
from pathlib import Path
import subprocess
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

LIST = "checkout.commits.list"
DIFF = "checkout.commits.file_diff"
OLD = "before name.txt"
NEW = 'after "name".txt'
PRIVATE = "outside-fixture-must-not-be-disclosed"


def exercise(binary, root, expect_unsupported):
    home, workspace, outside = (root / part for part in ("home", "workspace", "outside"))
    for directory in (home, workspace, outside):
        directory.mkdir(mode=0o700)
    env = {
        "HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_AUTHOR_DATE": "2026-01-02T03:04:05Z", "GIT_COMMITTER_DATE": "2026-01-02T03:04:05Z",
        "TOKIO_WORKER_THREADS": "2",
    }
    config = home / "config.json"
    config.write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }), encoding="utf-8")
    config.chmod(0o600)

    def git(*args, cwd=workspace):
        return subprocess.check_output(["git", "-c", "commit.gpgsign=false", *args],
                                       cwd=cwd, env=env, timeout=10, text=True).strip()

    def init(cwd):
        git("init", "--quiet", "--initial-branch=main", cwd=cwd)
        git("config", "user.name", "Fixture Author", cwd=cwd)
        git("config", "user.email", "fixture@example.invalid", cwd=cwd)

    def commit(subject, cwd=workspace):
        git("add", "--all", cwd=cwd)
        git("commit", "--quiet", "-m", subject, cwd=cwd)
        return git("rev-parse", "HEAD", cwd=cwd)

    init(outside)
    (outside / "private.txt").write_text(PRIVATE, encoding="utf-8")
    outside_sha = commit(PRIVATE, outside)
    init(workspace)
    (workspace / OLD).write_text("original\n", encoding="utf-8")
    (workspace / "binary.dat").write_bytes(b"\x00\xffinitial")
    first_sha = commit("First commit")
    git("branch", "feature/review")
    (workspace / "base only.txt").write_text("only on main\n", encoding="utf-8")
    base_sha = commit("Base-only change")
    git("switch", "--quiet", "feature/review")
    git("mv", "--", OLD, NEW)
    rename_sha = commit("Rename with spaces and quotes")
    (workspace / NEW).write_text("feature change\n", encoding="utf-8")
    (workspace / "binary.dat").write_bytes(b"\x00\x80updated")
    feature_sha = commit("Change text and binary")
    assert not git("remote")

    def cli(*args):
        proc = subprocess.run([binary, "--home", home, "--json", *args], cwd=workspace,
                              env=env, timeout=60, capture_output=True, text=True)
        assert proc.returncode == 0, (args, proc.stderr)
        return json.loads(proc.stdout)

    def request(wire, method, cwd=workspace, **fields):
        request_id = str(uuid4())
        wire.send(method + ".request", requestId=request_id, cwd=str(cwd), **fields)
        if expect_unsupported:
            reply = wire.receive("error", request_id, timeout=10)
            assert reply["error"] == f"unsupported request {method}.request", reply
            return None
        reply = wire.receive(method + ".response", request_id, timeout=15)
        assert reply["requestId"] == request_id and reply["cwd"] == str(cwd)
        assert all(reply[key] == value for key, value in fields.items()), reply
        assert PRIVATE not in json.dumps(reply)
        return reply

    def refusal(reply):
        error = reply["error"]
        assert isinstance(error, dict) and error["message"].strip(), reply
        assert error["code"] in {"NOT_ALLOWED", "NOT_GIT_REPO", "UNKNOWN"}, reply

    def test_history(reply, shas, classification):
        assert reply["error"] is None, reply
        assert [row["sha"] for row in reply["commits"]] == shas, reply
        assert [row["isOnBase"] for row in reply["commits"]] == classification
        for row in reply["commits"]:
            assert row["sha"].startswith(row["shortSha"]) and row["shortSha"]
            assert row["authorName"] == "Fixture Author"
            assert datetime.fromisoformat(row["authorDate"]).utcoffset() is not None
            assert row["isOnRemote"] is False
        return reply["commits"]

    def flatten(file):
        return [(line["type"], line["content"]) for hunk in file["hunks"] for line in hunk["lines"]
                if line["type"] != "header"]

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        assert cli("workspace", "create", workspace)["id"]
        credential = (home / "runtime/local-credential").read_text().strip()
        with Wire(endpoint["listen"], credential, "checkout-history-fixture") as wire:
            featured = request(wire, LIST)
            if expect_unsupported:
                request(wire, DIFF, sha=feature_sha, path=NEW)
                print("PASS: baseline explicitly rejects both unsupported checkout history requests")
                return
            assert featured["baseRef"] in {"main", "refs/heads/main"}, featured
            latest, rename, first = test_history(featured, [feature_sha, rename_sha, first_sha],
                                                 [False, False, True])
            assert [row["subject"] for row in (latest, rename, first)] == [
                "Change text and binary", "Rename with spaces and quotes", "First commit",
            ]
            assert rename["files"] == [{"path": NEW, "status": "renamed", "additions": 0, "deletions": 0}]
            expected_files = {
                NEW: {"path": NEW, "status": "modified", "additions": 1, "deletions": 1},
                "binary.dat": {"path": "binary.dat", "status": "modified", "additions": 0, "deletions": 0},
            }
            assert {file["path"]: file for file in latest["files"]} == expected_files
            assert any(file["path"] == OLD and file["status"] == "added" for file in first["files"])

            changed = request(wire, DIFF, sha=feature_sha, path=NEW)
            assert changed["error"] is None
            file = changed["file"]
            assert (file["path"], file["additions"], file["deletions"]) == (NEW, 1, 1)
            assert flatten(file) == [("remove", "original"), ("add", "feature change")]
            renamed = request(wire, DIFF, sha=rename_sha, path=NEW)
            assert renamed["error"] is None
            assert renamed["file"] == {
                "path": NEW, "oldPath": OLD, "status": "ok", "isNew": False, "isDeleted": False,
                "additions": 0, "deletions": 0, "hunks": [],
            }
            added = request(wire, DIFF, sha=first_sha, path=OLD)
            assert added["error"] is None
            assert added["file"]["path"] == OLD and added["file"]["isNew"] is True
            assert flatten(added["file"]) == [("add", "original")]

            for path in ("binary.dat", "absent.txt"):
                missing = request(wire, DIFF, sha=feature_sha, path=path)
                assert missing["file"] is None and missing["error"] is None, missing
            for sha, path in [
                (feature_sha, ""), (feature_sha, "../outside/private.txt"),
                (feature_sha, str(outside / "private.txt")), (feature_sha, ".git/config"),
                ("-invalid-ref", NEW), ("0" * 40, NEW),
            ]:
                denied = request(wire, DIFF, sha=sha, path=path)
                assert denied["file"] is None
                refusal(denied)
            denied = request(wire, LIST, cwd=outside)
            assert denied["baseRef"] is None and denied["commits"] == []
            refusal(denied)
            denied = request(wire, DIFF, cwd=outside, sha=outside_sha, path="private.txt")
            assert denied["file"] is None
            refusal(denied)

            assert git("rev-parse", "HEAD") == feature_sha and not git("status", "--porcelain")
            git("switch", "--quiet", "main")
            current_base = request(wire, LIST)
            assert current_base["baseRef"] is None, current_base
            test_history(current_base, [base_sha, first_sha], [True, True])
    print("PASS: checkout commit history, base classification, diffs and workspace boundaries")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--expect-unsupported", action="store_true", help="qualify an older host without these routes")
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-checkout-history-") as directory:
        exercise(options.binary.resolve(strict=True), Path(directory).resolve(), options.expect_unsupported)
