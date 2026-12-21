#!/usr/bin/env python3
"""Exercise the pinned worktree routes with disposable local Git and a loopback daemon."""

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


CREATE = "create_paseo_worktree_request"
LIST = "paseo_worktree_list_request"
ARCHIVE = "paseo_worktree_archive_request"
BINARY = b"\x00\xfffixture untracked data"


def request(wire, route, fields, *, id=None, success=True):
    id = id or str(uuid4())
    wire.send(route, requestId=id, **fields)
    payload = wire.receive(route.removesuffix("request") + "response", id, timeout=45)
    assert payload["requestId"] == id, payload
    if success:
        assert payload["error"] is None, payload
    else:
        assert payload["error"], payload
    if route == CREATE:
        assert (payload["workspace"] is not None) is success, payload
        assert payload["setupTerminalId"] is None, payload
    elif route == LIST:
        assert isinstance(payload["worktrees"], list), payload
        if not success:
            assert not payload["worktrees"], payload
    else:
        assert payload["success"] is success, payload
        assert not payload.get("removedDirectory"), payload
    return payload


def exercise(binary, root, sdk):
    home, repo, other, outside, unmanaged = (root / name for name in
                                            ("home", "checkout", "other", "outside", "unmanaged"))
    for directory in (home, repo, other, outside):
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
        return subprocess.check_output(["git", *args], cwd=cwd, env=env, timeout=15)

    def commit(name, contents, *, cwd=repo):
        (cwd / name).write_bytes(contents)
        git("add", "--", name, cwd=cwd)
        git("commit", "-qm", "Fixture " + name, cwd=cwd)
        return head(cwd)

    def head(cwd):
        return git("rev-parse", "HEAD", cwd=cwd).decode().strip()

    def branch(cwd):
        return git("branch", "--show-current", cwd=cwd).decode().strip()

    for path in (repo, other, outside):
        git("init", "-qb", "main", cwd=path)
        git("config", "user.name", "Fixture", cwd=path)
        git("config", "user.email", "fixture@example.invalid", cwd=path)
        git("config", "commit.gpgsign", "false", cwd=path)
        commit("tracked.txt", b"base contents\n", cwd=path)

    main_head = head(repo)
    git("switch", "-qc", "release")
    release_head = commit("release.txt", b"release contents\n")
    git("branch", "dormant")
    git("switch", "-q", "main")
    git("worktree", "add", "-qb", "external", unmanaged, "main")

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args],
                                cwd=repo, env=env, capture_output=True, text=True, timeout=60, check=True)
        return json.loads(result.stdout)

    def connect(endpoint):
        credential = (home / "runtime/local-credential").read_text().strip()
        return Wire(endpoint["listen"], credential, "legacy-worktree-fixture")

    def check_created(payload, expected):
        workspace = payload["workspace"]
        cwd = Path(workspace["workspaceDirectory"])
        assert cwd.is_absolute() and cwd.is_relative_to(home / "worktrees"), payload
        assert workspace["id"] and workspace["projectId"] == project, payload
        assert cwd.is_dir() and head(cwd) == expected, payload
        assert cwd != repo and branch(cwd)
        return workspace["id"], cwd

    def rows(wire, **scope):
        result = request(wire, LIST, scope)["worktrees"]
        assert len({item["worktreePath"] for item in result}) == len(result), result
        assert all(isinstance(item["createdAt"], str) and item["createdAt"] for item in result), result
        return {Path(item["worktreePath"]): (item["branchName"], item["head"]) for item in result}

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        anchor = cli("workspace", "create", repo)["id"]
        project = cli("workspace", "inspect", anchor)["projectId"]
        second_anchor = cli("workspace", "create", other)["id"]
        second_project = cli("workspace", "inspect", second_anchor)["projectId"]
        assert project and second_project != project
        local = {"cwd": str(repo), "projectId": project}
        feature_input = {**local, "refName": "refs/heads/release", "action": "branch-off",
                         "worktreeSlug": "legacy-fixture",
                         "firstAgentContext": {"prompt": "context is for naming only"}}
        dormant_input = {**local, "refName": "refs/heads/dormant", "action": "checkout",
                         "worktreeSlug": "legacy-dormant"}
        with connect(endpoint) as wire:
            assert rows(wire, repoRoot=str(repo)) == {}
            request(wire, LIST, {"cwd": str(outside)}, success=False)
            request(wire, LIST, {"cwd": str(repo), "repoRoot": str(other)}, success=False)
            before = git("worktree", "list", "--porcelain")
            for overrides in (
                {"cwd": str(outside)}, {"projectId": second_project}, {"refName": "HEAD~1"},
                {"refName": "refs/heads/missing"}, {"worktreeSlug": "../outside"}, {"action": "unknown"},
            ):
                request(wire, CREATE, {**feature_input, **overrides}, success=False)
            assert git("worktree", "list", "--porcelain") == before

            create_id = str(uuid4())
            created = request(wire, CREATE, feature_input, id=create_id)
            workspace, cwd = check_created(created, release_head)
            feature_branch = branch(cwd)
            assert feature_branch not in {"main", "release", "external"}
            linked = git("worktree", "list", "--porcelain")
            again = request(wire, CREATE, feature_input, id=create_id)
            assert check_created(again, release_head) == (workspace, cwd)
            request(wire, CREATE, {**feature_input, "worktreeSlug": "other-intent"}, id=create_id, success=False)
            assert git("worktree", "list", "--porcelain") == linked

            dormant_id = str(uuid4())
            dormant, dormant_cwd = check_created(
                request(wire, CREATE, dormant_input, id=dormant_id), release_head
            )
            assert dormant != workspace and branch(dormant_cwd) == "dormant"
            expected = {cwd: (feature_branch, release_head), dormant_cwd: ("dormant", release_head)}
            assert rows(wire, cwd=str(repo)) == expected
            assert rows(wire, repoRoot=str(repo)) == expected
            assert rows(wire, repoRoot=str(other)) == {}
            assert head(repo) == main_head and branch(repo) == "main"

            archive_input = {"worktreePath": str(cwd), "workspaceId": workspace,
                             "repoRoot": str(repo), "branchName": feature_branch}
            (cwd / "tracked.txt").write_bytes(b"staged changes\n")
            git("add", "--", "tracked.txt", cwd=cwd)
            (cwd / "tracked.txt").write_bytes(b"staged and unstaged changes\n")
            (cwd / "untracked.bin").write_bytes(BINARY)
            before = git("status", "--porcelain=v1", "-z", cwd=cwd)
            for overrides in (
                {"workspaceId": anchor}, {"workspaceId": dormant}, {"worktreePath": str(unmanaged)},
                {"repoRoot": str(other)}, {"branchName": "unmatched"},
                {"scope": "worktree"}, {"force": True}, {"deleteWorktreeFromDisk": True},
            ):
                request(wire, ARCHIVE, {**archive_input, **overrides}, success=False)
            request(wire, ARCHIVE, {"worktreePath": str(unmanaged)}, success=False)
            assert rows(wire, cwd=str(repo)) == expected

            archive_id = str(uuid4())
            archived = request(wire, ARCHIVE, archive_input, id=archive_id)
            assert request(wire, ARCHIVE, archive_input, id=archive_id) == archived
            assert rows(wire, cwd=str(repo)) == {dormant_cwd: ("dormant", release_head)}
            assert git("status", "--porcelain=v1", "-z", cwd=cwd) == before
            assert git("show", ":tracked.txt", cwd=cwd) == b"staged changes\n"
            assert (cwd / "tracked.txt").read_bytes() == b"staged and unstaged changes\n"
            assert (cwd / "untracked.bin").read_bytes() == BINARY

        (cwd / "later.txt").write_bytes(b"new edit after archive")
        linked = git("worktree", "list", "--porcelain")
        endpoint = host.restart()
        with connect(endpoint) as wire:
            repeated = request(wire, CREATE, dormant_input, id=dormant_id)
            assert check_created(repeated, release_head) == (dormant, dormant_cwd)
            assert request(wire, ARCHIVE, archive_input, id=archive_id) == archived
            request(wire, ARCHIVE, {"workspaceId": dormant, "worktreePath": str(dormant_cwd)},
                    id=archive_id, success=False)
            assert rows(wire, cwd=str(repo)) == {dormant_cwd: ("dormant", release_head)}
            assert (cwd / "later.txt").read_bytes() == b"new edit after archive"
            assert (cwd / "untracked.bin").read_bytes() == BINARY
            assert git("worktree", "list", "--porcelain") == linked
            request(wire, ARCHIVE, {"worktreePath": str(dormant_cwd)})
            assert rows(wire, repoRoot=str(repo)) == {}
            assert dormant_cwd.is_dir() and cwd.is_dir() and unmanaged.is_dir()

        if sdk:
            node = shutil.which("node")
            assert node, "Pinned SDK verification requires Node"
            credential = (home / "runtime/local-credential").read_text().strip()
            subprocess.run([node, Path(__file__).with_name("legacy_worktrees_codec.mjs"), *sdk,
                            endpoint["listen"], repo, project],
                           env={**env, "WORKTREE_FIXTURE_CREDENTIAL": credential}, check=True, timeout=180)

    print("PASS: pinned worktree creation, scoped listing, refusal and durable archive with data preserved")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", type=Path, nargs=3, metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-legacy-worktrees-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
