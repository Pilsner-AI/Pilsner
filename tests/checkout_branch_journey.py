#!/usr/bin/env python3
"""Exercise branch rename, manual refresh, and managed base changes over WebSocket."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

RENAME = "checkout.rename_branch"
REFRESH = "checkout.refresh"
SET_BASE = "workspace.base_branch.set"
HISTORY = "checkout.commits.list"


def exercise(binary, root, baseline):
    home, repo, plain, outside = (root / name for name in ("home", "repo", "plain", "outside"))
    for directory in (home, repo, plain, outside):
        directory.mkdir(mode=0o700)
    env = {
        "HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
        "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1", "TOKIO_WORKER_THREADS": "2",
    }
    config = home / "config.json"
    config.write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }), encoding="utf-8")
    config.chmod(0o600)

    def git(*args, cwd=repo):
        return subprocess.check_output(["git", "-c", "commit.gpgsign=false", *args],
                                       env=env, cwd=cwd, text=True, timeout=10).strip()

    def init(cwd):
        git("init", "-q", "-b", "main", cwd=cwd)
        git("config", "user.name", "Fixture Author", cwd=cwd)
        git("config", "user.email", "fixture@example.invalid", cwd=cwd)

    def commit(cwd, path, contents, subject):
        (cwd / path).write_text(contents + "\n", encoding="utf-8")
        git("add", "--", path, cwd=cwd)
        git("commit", "-qm", subject, cwd=cwd)
        return git("rev-parse", "HEAD", cwd=cwd)

    init(repo)
    main_sha = commit(repo, "note.txt", "main", "Main commit")
    git("switch", "-qc", "release")
    release_sha = commit(repo, "release.txt", "release", "Release commit")
    git("switch", "-qc", "topic/original", "main")
    init(outside)
    outside_sha = commit(outside, "outside.txt", "outside", "Outside commit")
    assert not git("remote")

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args], cwd=repo,
                                env=env, text=True, capture_output=True, timeout=60)
        assert result.returncode == 0, (args, result.stderr)
        return json.loads(result.stdout)

    def request(wire, method, request_id=None, **fields):
        request_id = request_id or str(uuid4())
        wire.send(method + ".request", requestId=request_id, **fields)
        if baseline:
            error = wire.receive("error", request_id, timeout=15)
            assert error["error"] == f"unsupported request {method}.request", error
            return
        reply = wire.receive(method + ".response", request_id, timeout=15)
        assert reply["requestId"] == request_id
        for key in ("cwd", "workspaceId"):
            if key in fields:
                assert reply[key] == fields[key], reply
        return reply

    def status(wire, cwd):
        request_id = str(uuid4())
        wire.send("checkout_status_request", cwd=str(cwd), requestId=request_id)
        reply = wire.receive("checkout_status_response", request_id, timeout=15)
        assert reply["cwd"] == str(cwd) and reply["error"] is None
        return reply

    def expect_checkout(reply, ok, *, branch=None, renamed=False):
        assert reply["success"] is ok
        assert set(reply) == {"cwd", "requestId", "success", "error"} | ({"currentBranch"} if renamed else set())
        if renamed:
            assert reply["currentBranch"] == branch
        if ok:
            assert reply["error"] is None
        else:
            assert reply["error"]["code"] in {"NOT_ALLOWED", "NOT_GIT_REPO", "UNKNOWN"}
            assert reply["error"]["message"].strip()

    def base(wire, workspace, ref, ok=True):
        reply = request(wire, SET_BASE, workspaceId=workspace, baseRef=ref)
        assert set(reply) == {"workspaceId", "requestId", "accepted", "baseRef", "error"}
        assert reply["accepted"] is ok and reply["baseRef"] == (ref if ok else None), reply
        if ok:
            assert reply["error"] is None
        else:
            assert isinstance(reply["error"], str) and reply["error"].strip()

    def classify(wire, cwd, ref, feature_sha, release_on_base):
        reply = request(wire, HISTORY, cwd=str(cwd))
        assert reply["error"] is None and reply["baseRef"] == ref, reply
        assert [(row["sha"], row["isOnBase"]) for row in reply["commits"]] == [
            (feature_sha, False), (release_sha, release_on_base), (main_sha, True),
        ], reply

    def connect(daemon, endpoint):
        token = (home / "runtime/local-credential").read_text().strip()
        return Wire(endpoint["listen"], token, "checkout-branch-fixture-" + str(daemon.child.pid))

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        anchor = cli("workspace", "create", repo)
        assert cli("workspace", "create", plain)["id"]
        with connect(daemon, endpoint) as wire:
            if baseline:
                request(wire, RENAME, cwd=str(repo), branch="topic/renamed")
                request(wire, REFRESH, cwd=str(repo))
                request(wire, SET_BASE, workspaceId=anchor["id"], baseRef="refs/heads/release")
                assert git("branch", "--show-current") == "topic/original"
                print("PASS: baseline explicitly rejects branch rename, refresh, and base set routes")
                return

            assert status(wire, repo)["currentBranch"] == "topic/original"
            head = git("rev-parse", "HEAD")
            (repo / "note.txt").write_text("leave dirty\n", encoding="utf-8")
            rename_id = str(uuid4())
            renamed = request(wire, RENAME, request_id=rename_id, cwd=str(repo), branch="topic/renamed")
            expect_checkout(renamed, True, branch="topic/renamed", renamed=True)
            assert git("branch", "--show-current") == "topic/renamed"
            assert git("branch", "--list", "topic/original") == ""
            assert git("rev-parse", "HEAD") == head and (repo / "note.txt").read_text() == "leave dirty\n"
            for branch in ("main", "-invalid"):
                expect_checkout(request(wire, RENAME, cwd=str(repo), branch=branch), False, renamed=True)
                assert git("branch", "--show-current") == "topic/renamed" and git("rev-parse", "HEAD") == head
            expect_checkout(request(wire, RENAME, cwd=str(outside), branch="refused"), False, renamed=True)
            assert git("branch", "--show-current", cwd=outside) == "main"
            assert git("rev-parse", "HEAD", cwd=outside) == outside_sha
            expect_checkout(request(wire, REFRESH, cwd=str(repo)), True)
            refreshed = status(wire, repo)
            assert (refreshed["currentBranch"], refreshed["isDirty"]) == ("topic/renamed", True)
            # A second socket must see a refresh even if it opens after the
            # checkout notification. Directory subscribers also need the reset.
            with connect(daemon, endpoint) as viewer:
                listing = str(uuid4())
                viewer.send("fetch_workspaces_request", requestId=listing, subscribe={})
                page = viewer.receive("fetch_workspaces_response", listing, timeout=15)
                observed = next(row for row in page["entries"] if row["id"] == anchor["id"])
                assert observed["branch"] == "topic/renamed", observed
                assert observed["gitRuntime"]["currentBranch"] == "topic/renamed", observed
                assert observed["gitRuntime"]["isDirty"] is True
                assert "remoteUrl" not in observed["gitRuntime"]
                assert observed["diffStat"] == {"additions": 1, "deletions": 1}, observed
                git("branch", "--move", "topic/outside-cli")
                (repo / "note.txt").write_text("main\n", encoding="utf-8")
                expect_checkout(request(wire, REFRESH, cwd=str(repo)), True)
                changed = viewer.receive("workspace_update", timeout=15)
                assert changed["workspace"]["id"] == anchor["id"], changed
                assert changed["workspace"]["branch"] == "topic/outside-cli", changed
                assert changed["workspace"]["gitRuntime"]["currentBranch"] == "topic/outside-cli"
                assert changed["workspace"]["gitRuntime"]["isDirty"] is False
                assert changed["workspace"]["diffStat"] is None, changed
                git("branch", "--move", "topic/renamed")
                (repo / "note.txt").write_text("leave dirty\n", encoding="utf-8")
                expect_checkout(request(wire, REFRESH, cwd=str(repo)), True)
            expect_checkout(request(wire, REFRESH, cwd=str(plain)), True)
            assert status(wire, plain)["isGit"] is False
            expect_checkout(request(wire, REFRESH, cwd=str(outside)), False)

            project = cli("workspace", "inspect", anchor["id"])["projectId"]
            made = cli("workspace", "create", "--isolation", "worktree", "--project", project,
                       "--new-branch", "feature/review", "--worktree-slug", "base-fixture",
                       "--base", "refs/heads/main")
            cwd = Path(made["cwd"])
            assert cwd.is_relative_to(home) and cwd != repo and made["isolation"] == "worktree"
            git("merge", "-q", "--ff-only", "release", cwd=cwd)
            feature_sha = commit(cwd, "feature.txt", "feature", "Feature commit")
            classify(wire, cwd, "refs/heads/main", feature_sha, False)
            base(wire, anchor["id"], "refs/heads/release", ok=False)
            base(wire, made["workspaceId"], "refs/heads/release")
            classify(wire, cwd, "refs/heads/release", feature_sha, True)
            base(wire, made["workspaceId"], "refs/heads/missing", ok=False)
            base(wire, made["workspaceId"], "HEAD~1", ok=False)
            classify(wire, cwd, "refs/heads/release", feature_sha, True)
            assert git("rev-parse", "HEAD", cwd=cwd) == feature_sha and not git("status", "--porcelain", cwd=cwd)
        with connect(daemon, daemon.restart()) as wire:
            assert status(wire, cwd)["baseRef"] in {"release", "refs/heads/release"}
            classify(wire, cwd, "refs/heads/release", feature_sha, True)
            # An old success must not rename the currently selected branch.
            git("branch", "--move", "topic/later")
            assert request(wire, RENAME, request_id=rename_id, cwd=str(repo), branch="topic/renamed") == renamed
            expect_checkout(request(wire, RENAME, request_id=rename_id, cwd=str(repo), branch="topic/different"),
                            False, renamed=True)
            assert git("branch", "--show-current") == "topic/later" and git("rev-parse", "HEAD") == head
    print("PASS: branch rename replay, manual refresh, managed base changes and restart")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--expect-unsupported", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-checkout-branch-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.expect_unsupported)
