#!/usr/bin/env python3
"""Exercise legacy change-request wire checkouts against a disposable HTTPS transport shim."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

ORIGIN = "https://github.com/fixture/demo.git"
CREATE = "create_paseo_worktree"
ARCHIVE = "paseo_worktree_archive"
SHIM = r"""
import json
import os
from pathlib import Path
import subprocess
import sys

args = sys.argv[1:]
options = iter(args)
for arg in options:
    if arg in ("-c", "-C"):
        next(options, None)
    elif not arg.startswith("-"):
        action = arg
        break
else:
    raise AssertionError("Missing Git command")

if action in ("ls-remote", "fetch", "pull", "push", "clone"):
    expected = "https://github.com/fixture/demo.git"
    assert action in ("ls-remote", "fetch") and args[-2] == expected, args
    assert os.environ.get("GIT_ALLOW_PROTOCOL") == "https", args
    with Path(os.environ["PR_FIXTURE_AUDIT"]).open("a") as audit:
        print(json.dumps([action, args[-1]]), file=audit)
    transport = ["--" if value == "--" else value for value in args]
    transport[-2] = os.environ["PR_FIXTURE_ORIGIN"]
    if action == "ls-remote" and Path(os.environ["PR_FIXTURE_MOVE"]).exists():
        checked = subprocess.run(["/usr/bin/git", *transport],
                                 env={**os.environ, "GIT_ALLOW_PROTOCOL": "file"}, check=True)
        subprocess.run(["/usr/bin/git","config","remote.origin.url",
                        "https://github.com/fixture/changed.git"], check=True)
        raise SystemExit(checked.returncode)
    os.environ["GIT_ALLOW_PROTOCOL"] = "file"
    os.execv("/usr/bin/git", ["/usr/bin/git", *transport])
os.execv("/usr/bin/git", ["/usr/bin/git", *args])
"""


def exercise(binary, root):
    home, repo, peer, bare, shims = (root / name for name in ("home", "repo", "peer", "origin", "tools"))
    for directory in (home, repo, peer, shims):
        directory.mkdir(mode=0o700)
    shim = shims / "git"
    shim.write_text("#!/usr/bin/python3\n" + SHIM, encoding="utf-8")
    shim.chmod(0o700)
    audit, move = (root / name for name in ("audit", "move-origin"))
    env = {"HOME": str(home), "TMPDIR": str(root), "PATH": str(shims) + os.pathsep + os.defpath,
           "LANG":"C.UTF-8","GIT_CONFIG_NOSYSTEM":"1","GIT_CONFIG_GLOBAL":os.devnull,
           "PR_FIXTURE_AUDIT":str(audit),"PR_FIXTURE_MOVE":str(move),"PR_FIXTURE_ORIGIN":str(bare)}

    def git(cwd, *args):
        return subprocess.check_output(["/usr/bin/git", "-c", "commit.gpgSign=false", *args],
                                       cwd=cwd, env=env, timeout=20, text=True).strip()

    for directory in (repo, peer):
        git(directory, "init", "-q", "-b", "main")
        git(directory, "config", "user.name", "Fixture")
        git(directory, "config", "user.email", "fixture@example.invalid")
        git(directory, "commit", "-qm", "Base", "--allow-empty")
    (peer / "from-pr.txt").write_text("first head\n", encoding="utf-8")
    git(peer, "add", "from-pr.txt")
    git(peer, "commit", "-qm", "First PR head")
    first = git(peer, "rev-parse", "HEAD")
    git(root, "clone", "-q", "--bare", "--", str(peer), str(bare))
    (peer / "from-pr.txt").write_text("second head\n", encoding="utf-8")
    git(peer, "commit", "-qam", "Second PR head")
    second = git(peer, "rev-parse", "HEAD")
    git(bare, "-c", "protocol.file.allow=always", "fetch", "--quiet", "--", str(peer), second)
    for number in (19, 20, 21):
        git(bare, "update-ref", f"refs/pull/{number}/head", first)
    git(repo, "remote", "add", "origin", ORIGIN)
    (repo / ".paseo").mkdir()
    (repo / ".paseo/setup.sh").write_text("touch SHOULD-NOT-RUN\n", encoding="utf-8")

    config = home / "config.json"
    config.touch(mode=0o600)

    def settings(*, trusted=None, network=False):
        config.write_text(json.dumps({
            "listen":"127.0.0.1:0",
            "trustedWorkspaces":[trusted] if trusted else [],
            "forge":{"allowNetwork":network,"git":"/usr/bin/git"},
            "providers":{name:{"disabled":True,"probe":False}
                         for name in ("claude","codex","copilot","omp","opencode","pi")},
        }), encoding="utf-8")

    def events():
        return [json.loads(line) for line in audit.read_text().splitlines()] if audit.exists() else []

    def connect(endpoint):
        token = (home / "runtime/local-credential").read_text().strip()
        return Wire(endpoint["listen"], token, "legacy-pr-worktree-fixture-" + str(uuid4()))

    def request(wire, kind, key=None, **fields):
        key = key or str(uuid4())
        wire.send(kind + "_request", requestId=key, **fields)
        return wire.receive(kind + "_response", key, timeout=30)

    def create(wire, key=None, **fields):
        return request(wire, CREATE, key, cwd=str(repo), **fields)

    modern = {"kind":"change_request","forge":"github","projectPath":"fixture/demo","number":19}
    settings(network=False)
    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        proc = subprocess.run([binary, "--home", home, "--json", "workspace", "create", repo],
                              cwd=repo, env=env, timeout=60, check=True, capture_output=True, text=True)
        owner = json.loads(proc.stdout)["id"]
        with connect(endpoint) as wire:
            assert create(wire, checkoutSource=modern)["workspace"] is None
        assert not events()
        settings(network=True)
        with connect(host.restart()) as wire:
            assert create(wire, checkoutSource=modern)["workspace"] is None
        assert not events()

        settings(trusted=owner, network=True)
        with connect(host.restart()) as wire:
            for extra in (
                {"checkoutSource": {**modern, "forge":"gitlab"}},
                {"checkoutSource": {**modern, "projectPath":"fixture/different"}},
                {"checkoutSource": modern, "githubPrNumber":19},
                {"checkoutSource": modern, "approvedOrigin":ORIGIN},
                {"checkoutSource": {**modern, "approvedOrigin":ORIGIN}},
                {"checkoutSource": modern, "refName":"main"},
            ):
                assert create(wire, **extra)["workspace"] is None
            git(repo, "remote", "set-url", "origin", "git@github.com:fixture/demo.git")
            assert create(wire, checkoutSource=modern)["workspace"] is None
            git(repo, "remote", "set-url", "origin", ORIGIN)
            git(repo, "config", "--add", "remote.origin.url", ORIGIN)
            assert create(wire, checkoutSource=modern)["workspace"] is None
            git(repo, "config", "--replace-all", "remote.origin.url", ORIGIN)
            assert not events()

            key = str(uuid4())
            reply = create(wire, key, checkoutSource=modern, worktreeSlug="first-pr")
            assert reply["error"] is None and reply["setupSkippedReason"], reply
            worktree = reply["workspace"]
            path = Path(worktree["workspaceDirectory"])
            assert path.is_relative_to(home / "worktrees")
            assert git(path, "rev-parse", "HEAD") == first
            assert not git(path, "branch", "--show-current")
            assert not (path / "SHOULD-NOT-RUN").exists()
            assert events() == [["ls-remote","refs/pull/19/head"],["fetch",first]]
            git(bare, "update-ref", "refs/pull/19/head", second)
            assert create(wire, key, checkoutSource=modern, worktreeSlug="first-pr") == reply
            assert git(path, "rev-parse", "HEAD") == first and len(events()) == 2
            other = create(wire, githubPrNumber=20)
            assert other["error"] is None and other["setupSkippedReason"], other
            assert git(Path(other["workspace"]["workspaceDirectory"]), "rev-parse", "HEAD") == first

            (path / "dirty.txt").write_text("retain checkout\n", encoding="utf-8")
            archive = request(wire, ARCHIVE, workspaceId=worktree["id"], worktreePath=str(path))
            assert archive["success"] and not archive["removedDirectory"], archive
            assert (path / "dirty.txt").read_text() == "retain checkout\n"

            move.touch()
            count = len(events())
            failed = create(wire, githubPrNumber=21)
            assert failed["workspace"] is None, failed
            assert events()[count:] == [["ls-remote","refs/pull/21/head"]]
            assert git(repo, "config", "remote.origin.url") == "https://github.com/fixture/changed.git"
    print("PASS: legacy PR checkout authorized a pinned origin, retained detached HEAD on replay, and kept archived files")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-legacy-pr-worktree-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve())
