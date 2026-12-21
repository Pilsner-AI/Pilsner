#!/usr/bin/env python3
"""Exercise both pinned local Git merge routes over a disposable loopback host."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


TO_BASE = "checkout_merge_request"
FROM_BASE = "checkout_merge_from_base_request"
CLEAN = {"baseRef": "main", "requireCleanTarget": True}
REGULAR = {**CLEAN, "strategy": "merge"}
SQUASH = {**CLEAN, "strategy": "squash"}


def request(wire, kind, cwd, fields, *, request_id=None, error=()):
    request_id = request_id or str(uuid4())
    wire.send(kind, cwd=str(cwd), requestId=request_id, **fields)
    reply = wire.receive(kind.removesuffix("request") + "response", request_id, timeout=30)
    assert set(reply) == {"cwd", "requestId", "success", "error"}, reply
    assert reply["cwd"] == str(cwd) and reply["requestId"] == request_id, reply
    if error:
        assert reply["success"] is False, reply
        assert reply["error"]["code"] in error and reply["error"]["message"], reply
    else:
        assert reply["success"] is True and reply["error"] is None, reply
    return reply


def exercise(binary, root, sdk):
    home, base, topic, conflict, outside = (root / name for name in
                                           ("home", "main", "topic", "conflict", "outside"))
    for directory in (home, base):
        directory.mkdir(mode=0o700)
    env = {"HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
           "GIT_TERMINAL_PROMPT": "0", "GIT_EDITOR": ":", "GIT_MERGE_AUTOEDIT": "no"}
    config = home / "config.json"
    config.write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "opencode", "pi", "omp")},
    }), encoding="utf-8")
    config.chmod(0o600)

    def git(cwd, *args):
        return subprocess.check_output(["git", *args], cwd=cwd, env=env, timeout=15, text=True).rstrip("\n")

    def put(cwd, filename, data):
        (cwd / filename).write_text(data, encoding="utf-8")

    def commit(cwd, filename, data):
        put(cwd, filename, data + "\n")
        git(cwd, "add", "--", filename)
        git(cwd, "commit", "-qm", data)
        return git(cwd, "rev-parse", "HEAD")

    def snapshot(cwd):
        return tuple(git(cwd, *args) for args in (("rev-parse", "HEAD"),
                                                ("branch", "--show-current"),
                                                ("status", "--porcelain=v1"),
                                                ("ls-files", "--stage")))

    def parents(cwd):
        return git(cwd, "show", "--no-patch", "--format=%P", "HEAD").split()

    git(base, "init", "-q", "-b", "main")
    git(base, "config", "user.name", "Fixture")
    git(base, "config", "user.email", "fixture@example.invalid")
    git(base, "config", "commit.gpgsign", "false")
    start = commit(base, "shared.txt", "Shared starting contents")
    for path in (topic, conflict, outside):
        git(base, "worktree", "add", "-qb", path.name, str(path), start)
    topic_head = commit(topic, "topic.txt", "Topic work")
    main_head = commit(base, "main.txt", "Base work")
    outside_head = commit(outside, "private.txt", "Unregistered checkout work")

    def register(path):
        run = subprocess.run([binary, "--home", home, "--json", "workspace", "create", path],
                             cwd=path, env=env, capture_output=True, text=True, timeout=60, check=True)
        return json.loads(run.stdout)["id"]

    def connect(endpoint):
        credential = (home / "runtime/local-credential").read_text().strip()
        return Wire(endpoint["listen"], credential, "checkout-merge-fixture")

    rejected = ("NOT_ALLOWED", "UNKNOWN")
    cases = []

    def save(wire, kind, cwd, fields, *, error=()):
        reply = request(wire, kind, cwd, fields, error=error)
        cases.append({"kind": kind, "cwd": str(cwd), "input": fields, "saved": reply})
        return reply

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        assert len({register(path) for path in (base, topic, conflict)}) == 3
        with connect(endpoint) as wire:
            request(wire, TO_BASE, topic, {**REGULAR, "baseRef": "outside"}, error=rejected)
            assert git(outside, "rev-parse", "HEAD") == outside_head
            assert not (outside / "topic.txt").exists()

            put(base, "main.txt", "Unsaved base edit\n")
            put(base, "untracked.txt", "Untracked base data\n")
            before = snapshot(base), snapshot(topic)
            request(wire, TO_BASE, topic, REGULAR, error=rejected)
            assert (snapshot(base), snapshot(topic)) == before
            assert (base / "main.txt").read_text() == "Unsaved base edit\n"
            assert (base / "untracked.txt").read_text() == "Untracked base data\n"
            put(base, "main.txt", "Base work\n")
            (base / "untracked.txt").unlink()

            save(wire, TO_BASE, topic, REGULAR)
            assert parents(base) == [main_head, topic_head], snapshot(base)
            assert (base / "topic.txt").read_text() == "Topic work\n"
            assert git(topic, "rev-parse", "HEAD") == topic_head
            assert git(base, "branch", "--show-current") == "main"
            assert git(topic, "branch", "--show-current") == "topic"

            squash_head = commit(topic, "squash.txt", "Squash work")
            base_before_squash = git(base, "rev-parse", "HEAD")
            save(wire, TO_BASE, topic, SQUASH)
            assert parents(base) == [base_before_squash], snapshot(base)
            assert (base / "squash.txt").read_text() == "Squash work\n"
            assert git(topic, "rev-parse", "HEAD") == squash_head
            assert (snapshot(base)[2], snapshot(topic)[2]) == ("", "")

            advanced_base = commit(base, "later.txt", "More base work")
            put(topic, "topic.txt", "Unsaved topic edit\n")
            before = snapshot(base), snapshot(topic)
            request(wire, FROM_BASE, topic, CLEAN, error=rejected)
            assert (snapshot(base), snapshot(topic)) == before
            assert (topic / "topic.txt").read_text() == "Unsaved topic edit\n"
            put(topic, "topic.txt", "Topic work\n")
            save(wire, FROM_BASE, topic, CLEAN)
            assert parents(topic) == [squash_head, advanced_base], snapshot(topic)
            assert (topic / "later.txt").read_text() == "More base work\n"

            conflict_head = commit(conflict, "shared.txt", "Conflict checkout version")
            conflict_base = commit(base, "shared.txt", "Conflict base version")
            save(wire, FROM_BASE, conflict, CLEAN, error=("MERGE_CONFLICT",))
            assert git(conflict, "rev-parse", "HEAD") == conflict_head
            assert git(conflict, "rev-parse", "MERGE_HEAD") == conflict_base
            assert git(conflict, "show", ":2:shared.txt") == "Conflict checkout version"
            assert git(conflict, "show", ":3:shared.txt") == "Conflict base version"
            data = (conflict / "shared.txt").read_text()
            assert "Conflict checkout version" in data and "Conflict base version" in data

        # Replays must not merge the newer heads, rerun the conflict, or change branches.
        git(topic, "switch", "-qc", "topic-after-restart")
        commit(topic, "new-topic.txt", "New topic head")
        commit(base, "new-base.txt", "New base head")
        original = {path: snapshot(path) for path in (base, topic, conflict, outside)}
        endpoint = host.restart()
        with connect(endpoint) as wire:
            for case in cases:
                saved = case["saved"]
                error = () if saved["error"] is None else (saved["error"]["code"],)
                replay = request(wire, case["kind"], case["cwd"], case["input"],
                                 request_id=saved["requestId"], error=error)
                assert replay == saved, (replay, saved)
        assert {path: snapshot(path) for path in original} == original
        assert (conflict / "shared.txt").read_text() == data
        assert not (base / "new-topic.txt").exists() and not (topic / "new-base.txt").exists()

        if sdk:
            node = shutil.which("node")
            assert node, "Pinned SDK verification requires Node"
            credential = (home / "runtime/local-credential").read_text().strip()
            subprocess.run([node, Path(__file__).with_name("checkout_merge_codec.mjs"), *sdk,
                            endpoint["listen"], json.dumps(cases)],
                           env={**env, "FORGE_FIXTURE_CREDENTIAL": credential}, check=True, timeout=180)
            assert {path: snapshot(path) for path in original} == original

    print("PASS: registered local merge targets, ordinary/squash/from-base, dirty/conflict safety and durable replay")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", type=Path, nargs=3, metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-checkout-merge-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
