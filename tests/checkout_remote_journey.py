#!/usr/bin/env python3
"""The graphical client transfers an exact ref to a disposable bare origin."""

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

URL = "https://github.com/fixture/pilsner-transfer.git"
PUSH = "checkout_push_request"
PULL = "checkout_pull_request"

# Only the fixture's executable redirects the approved HTTPS URL to a
# temporary repository. Production never permits file transport.
GIT = r'''#!/usr/bin/python3
import json, os, pathlib, subprocess, sys
root = pathlib.Path(sys.argv[0]).resolve().parent.parent
args = sys.argv[1:]
git = (root / "system-git").read_text().strip()
i = 0
while i < len(args):
    if args[i] == "-c":
        i += 2
    elif args[i] == "--no-pager":
        i += 1
    else:
        break
operation = args[i]
if operation in ("push", "fetch", "ls-remote"):
    assert os.environ["GIT_ALLOW_PROTOCOL"] == "https"
    assert os.environ["GIT_TERMINAL_PROMPT"] == "0"
    assert args[-3:-1] == ["--", "https://github.com/fixture/pilsner-transfer.git"], args
    assert "--force" not in args and "--mirror" not in args
    with (root / "calls").open("a") as out:
        print(json.dumps([operation,args[-1]]),file=out)
    args[-2] = str(root / "remote.git")
    os.environ["GIT_ALLOW_PROTOCOL"] = "file"
    if operation == "push" and (root / "lose-reply").exists():
        subprocess.run([git,*args],check=True,capture_output=True)
        print("unconfirmed fixture result")
        sys.exit(1)
os.execv(git,[git,*args])
'''


def exercise(binary, root, sdk):
    home, local, bare, peer, shim = (root / item for item in ("home","checkout","remote.git","peer","tools"))
    for directory in (home, local, bare, peer, shim):
        directory.mkdir(mode=0o700)
    system = shutil.which("git", path=os.defpath)
    assert system
    (root / "system-git").write_text(system)
    (shim / "git").write_text(GIT)
    (shim / "git").chmod(0o700)
    env = {"PATH": str(shim) + os.pathsep + os.defpath, "HOME": str(home), "TMPDIR": str(root),
           "LANG": "C.UTF-8", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
           "GIT_TERMINAL_PROMPT": "0"}

    def git(cwd, *args):
        return subprocess.run([system, *args], cwd=cwd, env=env, check=True, timeout=20,
                              capture_output=True, text=True).stdout.strip()

    def commit(cwd, data):
        (cwd / "work.txt").write_text(data)
        git(cwd, "add", "work.txt")
        git(cwd, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", data)
        return git(cwd, "rev-parse", "HEAD")

    def calls():
        log = root / "calls"
        return [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []

    def request(wire, method, *, success=False, key=None, **params):
        key = key or str(uuid4())
        wire.send(method, cwd=str(local), requestId=key, **params)
        result = wire.receive(method.replace("request", "response"), key, timeout=30)
        assert result["cwd"] == str(local) and result["success"] is success, result
        if success:
            assert result["error"] is None
        else:
            assert result["error"]["code"] in ("NOT_ALLOWED", "UNKNOWN"), result
            assert "unconfirmed fixture" not in str(result)
        return result

    def connect(endpoint):
        return Wire(endpoint["listen"], (home / "runtime/local-credential").read_text().strip(), "remote-fixture")

    def configure(workspace=None, *, network=True, writes=True):
        (home / "config.json").write_text(json.dumps({
            "listen":"127.0.0.1:0",
            "providers":{name:{"disabled":True,"probe":False}
                         for name in ("claude","codex","copilot","opencode","pi","omp")},
            "trustedWorkspaces":[workspace] if workspace else [],
            # The configured executable is the guarded fixture wrapper; it
            # delegates to the system Git after recording the safe transfer.
            "forge":{"git":str(shim / "git"),"allowNetwork":network,"allowWrites":writes},
        }))
        (home / "config.json").chmod(0o600)

    git(bare, "init", "-q", "--bare", "-b", "topic")
    git(local, "init", "-q", "-b", "topic")
    git(local, "remote", "add", "origin", URL)
    initial = commit(local, "first")
    git(local, "tag", "private-local-tag")
    configure()
    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        registration = subprocess.run([binary, "--home", home, "--json", "workspace", "create", local],
                                      env=env, check=True, capture_output=True, timeout=60)
        workspace = json.loads(registration.stdout)["id"]
        with connect(endpoint) as wire:
            request(wire, PUSH)
            request(wire, PULL)
        for enabled in (False, True):
            configure(workspace, network=enabled, writes=False)
            with connect(host.restart()) as wire:
                request(wire, PUSH)
                if not enabled:
                    request(wire, PULL)
        assert not calls(), "Denied transfer started a remote command"

        configure(workspace)
        endpoint = host.restart()
        with connect(endpoint) as wire:
            request(wire, PUSH, remote="https://github.com/other/project.git")
            git(local, "remote", "set-url", "--push", "origin", "https://github.com/other/project.git")
            request(wire, PUSH)
            git(local, "config", "--unset", "remote.origin.pushurl")
            # Exercise the real daemon's effective-config check separately from
            # the unit fixtures, which deliberately use a clean Git profile.
            profile = home / ".gitconfig"
            profile.write_text("[credential]\n\thelper = cache\n")
            try:
                request(wire, PUSH)
                request(wire, PULL)
            finally:
                profile.unlink()
            assert not calls()
            push_key = str(uuid4())
            pushed = request(wire, PUSH, key=push_key, success=True)
            assert git(bare, "rev-parse", "refs/heads/topic") == initial
            assert git(local, "rev-parse", "@{upstream}") == initial
            assert not git(bare, "tag", "--list")
            assert calls() == [["push", initial + ":refs/heads/topic"]]
            git(peer, "clone", "-q", str(bare), ".")
            updated = commit(peer, "from peer")
            git(peer, "push", "-q", "origin", "topic")
            (local / "work.txt").write_text("unsaved")
            request(wire, PULL)
            assert (local / "work.txt").read_text() == "unsaved"
            assert len(calls()) == 1
            (local / "work.txt").write_text("first")
            pull_key = str(uuid4())
            pulled = request(wire, PULL, key=pull_key, success=True)
            assert git(local, "rev-parse", "HEAD") == updated
            assert (local / "work.txt").read_text() == "from peer"
            assert calls()[1:] == [["ls-remote", "refs/heads/topic"], ["fetch", updated]]
        if sdk:
            credential = (home / "runtime/local-credential").read_text().strip()
            subprocess.run([shutil.which("node"), Path(__file__).with_name("forge_merge_codec.mjs"),
                            *sdk, endpoint["listen"], local, "--remote"],
                           env={**env, "FORGE_FIXTURE_CREDENTIAL":credential}, check=True, timeout=180)
            assert git(local, "rev-parse", "HEAD") == git(bare, "rev-parse", "HEAD") == updated

        with connect(endpoint) as wire:
            unconfirmed = commit(local, "accepted without ack")
            (root / "lose-reply").touch()
            missing = str(uuid4())
            uncertain = request(wire, PUSH, key=missing)
            assert uncertain["error"]["code"] == "UNKNOWN"
            assert "unknown" in uncertain["error"]["message"].lower()
            assert git(bare, "rev-parse", "HEAD") == unconfirmed
            (root / "lose-reply").unlink()
        new_head = commit(local, "do not send this")
        before = calls()
        with connect(host.restart()) as wire:
            assert request(wire, PUSH, key=missing) == uncertain
            assert request(wire, PUSH, success=True, key=push_key) == pushed
            assert request(wire, PULL, success=True, key=pull_key) == pulled
            request(wire, PULL, key=push_key)
            assert before == calls()
            assert git(local, "rev-parse", "HEAD") == new_head
            assert git(bare, "rev-parse", "HEAD") == unconfirmed
            git(peer, "pull", "--ff-only", "-q")
            diverged = commit(peer, "remote has moved")
            git(peer, "push", "-q", "origin", "topic")
            request(wire, PUSH)
            request(wire, PULL)
            assert git(local, "rev-parse", "HEAD") == new_head
            assert git(bare, "rev-parse", "HEAD") == diverged
            assert (local / "work.txt").read_text() == "do not send this"
    print("PASS: exact Git transfers, trust, refused divergence, preserved local edits and lost-reply replay")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", type=Path, nargs=3)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-remote-git-") as tmp:
        exercise(args.binary.resolve(strict=True), Path(tmp).resolve(), args.sdk)
