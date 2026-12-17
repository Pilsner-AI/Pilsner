#!/usr/bin/env python3
"""Exercise checkout stash operations through the real daemon WebSocket."""

import argparse
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

PRIVATE = "outside-workspace-contents"


def exercise(binary, root, expect_unsupported):
    home, workspace, outside = (root / part for part in ("home", "workspace", "outside"))
    for directory in (home, workspace, outside):
        directory.mkdir(mode=0o700)
    env = {
        "HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2",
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

    def put(path, value):
        path.write_text(value + "\n", encoding="utf-8")

    def create_repo(directory):
        git("init", "--quiet", "--initial-branch=main", cwd=directory)
        git("config", "user.name", "Fixture Author", cwd=directory)
        git("config", "user.email", "fixture@example.invalid", cwd=directory)
        put(directory / "tracked.txt", "base")
        git("add", "--all", cwd=directory)
        git("commit", "--quiet", "-m", "initial", cwd=directory)
        assert not git("remote", cwd=directory)

    for directory in (outside, workspace):
        create_repo(directory)
    put(outside / "tracked.txt", PRIVATE)
    git("stash", "push", "--quiet", "-m", PRIVATE, cwd=outside)
    put(outside / "tracked.txt", "unregistered change")

    def cli(*args):
        proc = subprocess.run([binary, "--home", home, "--json", *args], cwd=workspace, env=env,
                              timeout=60, capture_output=True, text=True)
        assert proc.returncode == 0, (args, proc.stderr)
        return json.loads(proc.stdout)

    def request(wire, action, cwd=workspace, ok=True, request_id=None, **fields):
        request_id = request_id or str(uuid4())
        method = f"stash_{action}"
        wire.send(method + "_request", cwd=str(cwd), requestId=request_id, **fields)
        if expect_unsupported:
            reply = wire.receive("error", request_id, timeout=10)
            assert reply["error"] == f"unsupported request {method}_request", reply
            return None
        reply = wire.receive(method + "_response", request_id, timeout=15)
        field = "entries" if action == "list" else "success"
        assert set(reply) == {"cwd", "requestId", field, "error"}, reply
        assert (reply["cwd"], reply["requestId"]) == (str(cwd), request_id), reply
        assert PRIVATE not in json.dumps(reply)
        if action != "list":
            assert reply["success"] is ok, reply
        if ok:
            assert reply["error"] is None, reply
        else:
            assert action != "list" or reply["entries"] == [], reply
            error = reply["error"]
            assert error["code"] in {"NOT_ALLOWED", "NOT_GIT_REPO", "MERGE_CONFLICT", "UNKNOWN"}, reply
            assert error["message"].strip(), reply
        return reply.get("entries") if action == "list" else reply["error"]

    def stashes(cwd=workspace):
        return git("stash", "list", "--format=%H", cwd=cwd).splitlines()

    def entry(index, branch=None, label=None):
        suffix = f"paseo-auto-stash: {branch}" if branch else label
        return {"index": index, "branch": branch, "message": f"On main: {suffix}", "isPaseo": branch is not None}

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        assert cli("workspace", "create", workspace)["id"]
        credential = (home / "runtime/local-credential").read_text().strip()
        with Wire(endpoint["listen"], credential, "checkout-stash-fixture") as wire:
            if expect_unsupported:
                request(wire, "list")
                request(wire, "save", branch="fixture")
                request(wire, "pop", stashIndex=0)
                print("PASS: baseline explicitly rejects all three unsupported stash requests")
                return

            tracked = workspace / "tracked.txt"
            untracked = workspace / "untracked.bin"
            initial = git("rev-parse", "HEAD")
            assert request(wire, "list") == []
            request(wire, "save", branch="no changes")
            assert not stashes() and not git("status", "--porcelain")

            put(tracked, "first tracked change")
            git("add", "--", "tracked.txt")
            untracked.write_bytes(b"\x00\xfffirst untracked bytes")
            saved = str(uuid4())
            request(wire, "save", branch="  feature/older  ", request_id=saved)
            assert tracked.read_text() == "base\n" and not untracked.exists()
            older, = stashes()
            put(tracked, "manual git stash")
            request(wire, "save", branch="  feature/older  ", request_id=saved)
            request(wire, "save", branch="different", request_id=saved, ok=False)
            assert stashes() == [older] and tracked.read_text() == "manual git stash\n"
            git("stash", "push", "--quiet", "-m", "manual fixture")
            manual, _ = stashes()
            put(tracked, "stash side of conflict")
            request(wire, "save")
            newer, _, _ = stashes()
            assert not git("status", "--porcelain")
            assert request(wire, "list") == [entry(0, "unnamed"), entry(2, "feature/older")]
            assert request(wire, "list", paseoOnly=False) == [
                entry(0, "unnamed"), entry(1, label="manual fixture"), entry(2, "feature/older"),
            ]

            request(wire, "pop", stashIndex=17, ok=False)
            assert stashes() == [newer, manual, older] and not git("status", "--porcelain")
            outsider_stashes = stashes(outside)
            for action, fields in [("list", {}), ("save", {"branch": "refused"}), ("pop", {"stashIndex": 0})]:
                request(wire, action, cwd=outside, ok=False, **fields)
                assert stashes(outside) == outsider_stashes
                assert (outside / "tracked.txt").read_text() == "unregistered change\n"
                assert stashes() == [newer, manual, older] and not git("status", "--porcelain")

            popped = str(uuid4())
            request(wire, "pop", stashIndex=2, request_id=popped)
            request(wire, "pop", stashIndex=2, request_id=popped)
            request(wire, "pop", stashIndex=1, request_id=popped, ok=False)
            assert tracked.read_text() == "first tracked change\n"
            assert untracked.read_bytes() == b"\x00\xfffirst untracked bytes"
            assert stashes() == [newer, manual]
            assert git("diff", "--cached", "--name-only") == ""
            assert git("rev-parse", "HEAD") == initial
            assert request(wire, "list") == [entry(0, "unnamed")]

            untracked.unlink()
            put(tracked, "committed side of conflict")
            git("add", "--", "tracked.txt")
            git("commit", "--quiet", "-m", "divergent tracked edit")
            head = git("rev-parse", "HEAD")
            conflicted = str(uuid4())
            conflict = request(wire, "pop", stashIndex=0, request_id=conflicted, ok=False)
            assert conflict["code"] == "MERGE_CONFLICT"
            assert git("diff", "--name-only", "--diff-filter=U") == "tracked.txt"
            assert "committed side of conflict" in tracked.read_text()
            assert "stash side of conflict" in tracked.read_text()
            assert stashes() == [newer, manual] and git("rev-parse", "HEAD") == head
            assert request(wire, "list") == [entry(0, "unnamed")]
        daemon.stop()
        # Model an interrupted publication after Git changed its reflog.
        db = sqlite3.connect(home / "data/pilsner.db")
        try:
            with db:
                assert db.execute("UPDATE operations SET phase='accepted' WHERE kind='stash' AND key=?",
                                  (saved,)).rowcount == 1
        finally:
            db.close()
        endpoint = daemon.start()
        credential = (home / "runtime/local-credential").read_text().strip()
        with Wire(endpoint["listen"], credential, "checkout-stash-retry") as wire:
            request(wire, "pop", stashIndex=2, request_id=popped)
            denied = request(wire, "pop", stashIndex=0, request_id=conflicted, ok=False)
            assert denied["code"] == "MERGE_CONFLICT"
            unknown = request(wire, "save", branch="  feature/older  ", request_id=saved, ok=False)
            assert unknown["code"] == "UNKNOWN" and "outcome unknown" in unknown["message"]
            assert stashes() == [newer, manual] and git("rev-parse", "HEAD") == head
            assert git("diff", "--name-only", "--diff-filter=U") == "tracked.txt"
    print("PASS: stash save, filtered order, indexed pop, conflict retention and restart replay")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--expect-unsupported", action="store_true", help="check a baseline without stash routes")
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-checkout-stash-") as directory:
        exercise(options.binary.resolve(strict=True), Path(directory).resolve(), options.expect_unsupported)
