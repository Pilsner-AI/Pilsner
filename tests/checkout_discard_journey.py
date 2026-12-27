#!/usr/bin/env python3
"""Exercise selected checkout discard and recovery over a disposable loopback host."""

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


REQUEST = "checkout.discard_changes.request"
RESPONSE = "checkout.discard_changes.response"
LITERAL = "file[1].txt"
PRIVATE = "discard-fixture-private-content"
BINARY = b"\x00\xfffixture untracked data"


def request(wire, cwd, paths, *, request_id=None, success=False):
    request_id = request_id or str(uuid4())
    wire.send(REQUEST, cwd=str(cwd), paths=paths, requestId=request_id)
    payload = wire.receive(RESPONSE, request_id, timeout=30)
    assert set(payload) == {"cwd", "requestId", "success", "error"}, payload
    assert (payload["cwd"], payload["requestId"]) == (str(cwd), request_id), payload
    assert payload["success"] is success and PRIVATE not in json.dumps(payload), payload
    if success:
        assert payload["error"] is None, payload
    else:
        error = payload["error"]
        assert error["code"] in {"NOT_ALLOWED", "UNKNOWN", "NOT_GIT_REPO"}, payload
        assert error["message"].strip(), payload
    return payload


def exercise(binary, root, sdk):
    home, repo, outside = (root / name for name in ("home", "checkout", "outside"))
    nested = repo / "child"
    for directory in (home, repo, outside, nested):
        directory.mkdir(mode=0o700)
    env = {"HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1", "GIT_TERMINAL_PROMPT": "0"}
    config = home / "config.json"
    config.write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }), encoding="utf-8")
    config.chmod(0o600)

    def git(*args, cwd=repo):
        return subprocess.check_output(["git", "--literal-pathspecs", *args], cwd=cwd,
                                       env=env, timeout=15)

    def init(cwd, files):
        git("init", "-qb", "main", cwd=cwd)
        git("config", "user.name", "Fixture", cwd=cwd)
        git("config", "user.email", "fixture@example.invalid", cwd=cwd)
        git("config", "commit.gpgsign", "false", cwd=cwd)
        for name, content in files.items():
            (cwd / name).write_bytes(content)
        git("add", "--", *files, cwd=cwd)
        git("commit", "-qm", "Fixture", cwd=cwd)

    init(repo, {name: b"base\n" for name in (
        LITERAL, "file1.txt", "stage only.txt", "untouched.txt", "other staged.txt",
        "0.20.1 sdk.txt", "main sdk.txt",
    )} | {".gitignore": b"ignored.txt\n"})
    for path in (nested, outside):
        init(path, {"secret.txt": b"base secret\n"})
        (path / "secret.txt").write_text(PRIVATE, encoding="utf-8")

    working = {
        LITERAL: b"unstaged selected edit\n",
        "file1.txt": b"similar unselected edit\n",
        "stage only.txt": b"selected staged only\n",
        "staged new.txt": b"selected staged addition\n",
        "selected.bin": BINARY,
        "untouched.txt": b"unselected tracked edit\n",
        "untouched.bin": b"unselected untracked data\n",
        "other staged.txt": b"unrelated staged edit\n",
        "ignored.txt": b"ignored data\n",
        "0.20.1 sdk.txt": b"Pinned SDK edit\n",
        "main sdk.txt": b"Pinned SDK edit\n",
    }
    for name, content in working.items():
        (repo / name).write_bytes(content)
    git("add", "--", "stage only.txt", "staged new.txt", "other staged.txt")
    (repo / LITERAL).write_bytes(b"staged selected edit\n")
    git("add", "--", LITERAL)
    (repo / LITERAL).write_bytes(working[LITERAL])
    (repo / "link.txt").symlink_to(outside / "secret.txt")
    selected = [LITERAL, "stage only.txt", "staged new.txt", "selected.bin"]

    def stashes():
        return git("stash", "list", "--format=%H %s").decode().splitlines()

    def snapshot():
        return (git("rev-parse", "HEAD"), git("status", "--porcelain=v1", "-z", "-uall"),
                git("ls-files", "--stage", "-z"), stashes(),
                {name: (repo / name).read_bytes() for name in working if (repo / name).exists()},
                os.readlink(repo / "link.txt"),
                tuple((path / "secret.txt").read_bytes() for path in (nested, outside)))

    def register(path):
        result = subprocess.run([binary, "--home", home, "--json", "workspace", "create", path],
                                cwd=path, env=env, capture_output=True, text=True, timeout=60, check=True)
        return json.loads(result.stdout)["id"]

    def connect(endpoint):
        credential = (home / "runtime/local-credential").read_text().strip()
        return Wire(endpoint["listen"], credential, "checkout-discard-fixture")

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        workspace_id = register(repo)
        rename_repo = root / "rename-checkout"
        rename_repo.mkdir(mode=0o700)
        source, destination, unrelated = "source[1].txt", "destination.txt", "unrelated.txt"
        init(rename_repo, {source: b"original contents\n", unrelated: b"base\n"})
        register(rename_repo)
        git("mv", "--", source, destination, cwd=rename_repo)
        (rename_repo / destination).write_bytes(b"changed after staging the rename\n")
        (rename_repo / unrelated).write_bytes(b"unrelated unstaged change\n")
        rename_status = git("status", "--porcelain=v1", "-z", cwd=rename_repo)
        with connect(endpoint) as wire:
            request(wire, rename_repo, [destination])
            request(wire, rename_repo, [source])
            assert git("status", "--porcelain=v1", "-z", cwd=rename_repo) == rename_status
            assert not git("stash", "list", cwd=rename_repo)
            request(wire, rename_repo, [source, destination], success=True)
            assert (rename_repo / source).read_bytes() == b"original contents\n"
            assert not (rename_repo / destination).exists()
            assert (rename_repo / unrelated).read_bytes() == b"unrelated unstaged change\n"
            assert git("status", "--porcelain=v1", "-z", cwd=rename_repo) == b" M unrelated.txt\0"
            assert git("show", f"stash@{{0}}^2:{destination}", cwd=rename_repo) == b"original contents\n"
            assert git("show", f"stash@{{0}}:{destination}", cwd=rename_repo) == b"changed after staging the rename\n"
            before = snapshot()
            request(wire, repo, selected)
            assert snapshot() == before, "Refusal with unrelated staged data changed checkout state"
            git("restore", "--staged", "--", "other staged.txt")
            assert (repo / "other staged.txt").read_bytes() == working["other staged.txt"]
            before = snapshot()
            for paths in (
                [], None, "not a list", [42], [LITERAL, LITERAL],
                [LITERAL, "../outside/secret.txt"], [LITERAL, str(outside / "secret.txt")],
                [LITERAL, "child/secret.txt"], [LITERAL, ".git/config"],
                [LITERAL, "link.txt"], [LITERAL, "ignored.txt"],
                [LITERAL, "missing.txt"], [LITERAL, "child"],
            ):
                request(wire, repo, paths)
                assert snapshot() == before, (paths, "Invalid selection partially changed state")
            request(wire, outside, ["secret.txt"])
            assert snapshot() == before, "Unregistered checkout was modified"

            receipt_id = str(uuid4())
            receipt = request(wire, repo, selected, request_id=receipt_id, success=True)
            assert (repo / LITERAL).read_bytes() == b"base\n"
            assert (repo / "stage only.txt").read_bytes() == b"base\n"
            assert not (repo / "staged new.txt").exists() and not (repo / "selected.bin").exists()
            assert git("diff", "--cached", "--name-only") == b""
            for name in set(working) - set(selected):
                assert (repo / name).read_bytes() == working[name], name

            stash, = stashes()
            revision, message = stash.split(" ", 1)
            assert "pilsner-discard:" in message, stash
            assert git("show", f"{revision}:{LITERAL}") == working[LITERAL]
            assert git("show", f"{revision}^2:{LITERAL}") == b"staged selected edit\n"
            assert git("show", f"{revision}^2:stage only.txt") == working["stage only.txt"]
            assert git("show", f"{revision}^2:staged new.txt") == working["staged new.txt"]
            assert git("show", f"{revision}^3:selected.bin") == BINARY
            assert set(git("diff", "--name-only", "-z", f"{revision}^1", revision).split(b"\0")) - {b""} == {
                os.fsencode(path) for path in selected if path != "selected.bin"
            }

        (repo / LITERAL).write_bytes(b"new staged edit\n")
        git("add", "--", LITERAL)
        (repo / LITERAL).write_bytes(b"new unstaged edit\n")
        (repo / "selected.bin").write_bytes(b"new untracked data")
        before = snapshot()
        endpoint = host.restart()
        with connect(endpoint) as wire:
            assert request(wire, repo, selected, request_id=receipt_id, success=True) == receipt
            request(wire, repo, ["untouched.txt"], request_id=receipt_id)
        assert snapshot() == before, "Replay touched new edits, the index, or recovery stash"

        if sdk:
            git("restore", "--staged", "--", LITERAL)
            node = shutil.which("node")
            assert node, "Pinned SDK verification requires Node"
            credential = (home / "runtime/local-credential").read_text().strip()
            subprocess.run([node, Path(__file__).with_name("checkout_discard_codec.mjs"), *sdk,
                            endpoint["listen"], repo],
                           env={**env, "DISCARD_FIXTURE_CREDENTIAL": credential}, check=True, timeout=180)
            assert len(stashes()) == 3 and stashes()[-1] == stash
            for name in ("0.20.1 sdk.txt", "main sdk.txt"):
                assert (repo / name).read_bytes() == b"base\n", name
            assert (repo / LITERAL).read_bytes() == b"new unstaged edit\n"
            assert (repo / "selected.bin").read_bytes() == b"new untracked data"

        assert register(nested) != workspace_id
        before = snapshot()
        with connect(endpoint) as wire:
            request(wire, repo, ["untouched.txt", "child/secret.txt"])
            request(wire, repo, ["untouched.txt"])
        assert snapshot() == before, "Nested registration permitted a whole checkout edit"

    print("PASS: literal checkout discard, preserved unrelated data, recoverable selection and durable replay")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", type=Path, nargs=3, metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-checkout-discard-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
