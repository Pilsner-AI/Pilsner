#!/usr/bin/env python3
"""Exercise managed worktree commands against disposable Git and a real host."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost


def exercise(binary, root):
    home, repo, remote = root / "home", root / "source", root / "origin.git"
    home.mkdir(mode=0o700)
    repo.mkdir()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("codex", "claude", "opencode", "omp", "pi", "copilot")},
    }))
    env = {name: os.environ[name] for name in ("PATH", "LANG", "TMPDIR") if name in os.environ}
    env.update(HOME=str(root), GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")

    def git(*args):
        return subprocess.check_output(["git", *args], env=env, cwd=repo, text=True, timeout=30).strip()

    def call(*args, fail=False, scope=None, cwd=repo):
        child = env.copy()
        if scope is not None:
            child["PILSNER_WORKSPACE_ID"] = scope
        proc = subprocess.run([binary, "--home", home, *args], cwd=cwd, env=child,
                              capture_output=True, text=True, timeout=60)
        assert (proc.returncode != 0) == fail, (args, proc.stderr, proc.stdout)
        return proc.stderr if fail else proc.stdout

    def wt(*args, **opts):
        return json.loads(call("worktree", *args, "--json", **opts))

    git("init", "-q", "-b", "main")
    git("init", "-q", "--bare", str(remote))
    git("remote", "add", "origin", str(remote))
    git("config", "user.email", "fixture@example.invalid")
    git("config", "user.name", "Fixture")
    tracked = repo / "tracked"
    tracked.write_text("remote\n")
    git("add", "tracked")
    git("commit", "-qm", "remote")
    git("push", "-q", "origin", "HEAD:refs/heads/main", "HEAD:refs/pull/42/head")
    tracked.write_text("local\n")
    git("commit", "-qam", "local")
    git("branch", "existing")
    git("worktree", "add", "--quiet", "--detach", str(root / "manual"))
    with FixtureHost(binary, home, env) as host:
        host.start()
        assert wt("ls", fail=True)["error"]["code"] == "WORKTREE_LIST_FAILED"
        anchor = json.loads(call("--json", "workspace", "create", str(repo)))["id"]
        assert wt("ls") == []
        create = ("create", "--mode", "branch-off", "--new-branch", "feature/review", "--base", "main")
        first = wt(*create, "--key", "create-one")
        path = Path(first["worktreePath"])
        assert first["name"] == path.name and first["branchName"] == "feature/review"
        assert (path / "tracked").read_text() == "remote\n"
        assert wt(*create, "--key", "create-one") == first
        assert wt(*create, "--key", "create-one", "--branch", "wrong", fail=True)["error"]
        assert wt("create", "--mode", "checkout-branch", "--branch", "existing",
                  "--key", "create-one", fail=True)["error"]
        assert wt("ls") == [{"name": path.name, "branch": "feature/review", "cwd": str(path), "agent": "-"}]
        assert call("worktree", "ls", "-q").strip() == path.name
        assert "BRANCH" in call("worktree", "ls")
        assert wt("ls", "--cwd", str(repo), cwd=root) == wt("ls")
        assert wt("ls", scope=anchor) == []
        assert wt("ls", cwd=path) == wt("ls")
        managed = json.loads(call("--json", "workspace", "list"))
        tree_id = next(row["id"] for row in managed if row["cwd"] == str(path))
        assert wt("ls", scope=tree_id) == wt("ls")
        assert wt("archive", path.name, scope=anchor, fail=True)["error"]
        assert wt("ls", "--cwd", str(root), scope=anchor, fail=True)["error"]
        assert wt("archive", str(root / "manual"), fail=True)["error"]
        existing = wt("create", "--mode", "checkout-branch", "--branch", "existing")
        assert (Path(existing["worktreePath"]) / "tracked").read_text() == "local\n"
        pr = wt("create", "--mode", "checkout-pr", "--pr-number", "42")
        assert (Path(pr["worktreePath"]) / "tracked").read_text() == "remote\n"
        assert git("-C", pr["worktreePath"], "branch", "--show-current") == ""
        assert len(wt("ls")) == 3
        assert len(wt("ls", scope=tree_id)) == 1
        assert wt("archive", existing["name"], scope=tree_id, fail=True)["error"]
        # Two valid matches must never silently select whichever Git listed first.
        git("-C", existing["worktreePath"], "switch", "-qc", path.name)
        assert "ambiguous" in wt("archive", path.name, fail=True)["error"]["message"]
        git("-C", existing["worktreePath"], "switch", "-q", "existing")
        assert len(wt("ls")) == 3
        git("-C", str(path), "switch", "-qc", "changed-by-git")
        assert any(row["branch"] == "changed-by-git" for row in wt("ls"))
        (path / "tracked").write_text("unsaved changes\n")
        assert "unscoped local owner" in wt(
            "archive", path.name, "--force", scope=tree_id, fail=True
        )["error"]["message"]
        archive = ("archive", "changed-by-git", "--key", "keep-dirty")
        result = wt(*archive)
        assert result["name"] == path.name and result["status"] == "archived"
        assert not result["removedDirectory"] and result["directoryLeftBehind"]["path"] == str(path)
        assert len(wt("ls")) == 2
        host.restart()
        assert wt(*archive) == result
        assert wt("create", "--mode", "checkout-branch", "--branch", "existing",
                  "--key", "create-one", fail=True)["error"]
        assert wt("archive", existing["name"], "--key", "keep-dirty", fail=True)["error"]
        assert (path / "tracked").read_text() == "unsaved changes\n"
        assert tracked.read_text() == "local\n" and git("branch", "--show-current") == "main"
        assert git("worktree", "list", "--porcelain").count("worktree ") == 5
        assert wt("archive", existing["worktreePath"])["name"] == existing["name"]
        assert wt("archive", pr["name"])["name"] == pr["name"]
        assert wt("ls") == []
        project = json.loads(call("workspace", "inspect", anchor, "--json"))["projectId"]
        make = ("workspace", "create", "--isolation", "worktree", "--project", project,
                "--new-branch", "another/topic", "--worktree-slug", "verify-topic",
                "--title", "Review", "--base", "refs/heads/main", "--background",
                "--key", "workspace-tree", "--json")
        row = json.loads(call(*make, cwd=root))
        assert row["name"] == "Review" and row["isolation"] == "worktree" and row["background"]
        assert Path(row["cwd"]).name == "verify-topic"
        assert (Path(row["cwd"]) / "tracked").read_text() == "local\n"
        assert json.loads(call(*make, cwd=root)) == row
        assert len(wt("ls")) == 1
        for invalid in (("--mode", "checkout-pr", "--branch", "main", "--pr-number", "42"),
                        ("--mode", "checkout-branch"), ("--mode", "branch-off", "--forge", "github")):
            call("workspace", "create", "--isolation", "worktree", *invalid, fail=True)
        assert len(wt("ls")) == 1
        pulled = json.loads(call("workspace", "create", "--isolation", "worktree", "--mode", "checkout-pr",
                                 "--forge", "github", "--pr-number", "42", "--path", str(repo), "--json"))
        assert (Path(pulled["cwd"]) / "tracked").read_text() == "remote\n"
        git("branch", "from-workspace")
        branch = json.loads(call("workspace", "create", "--isolation", "worktree",
                                 "--mode", "checkout-branch", "--branch", "from-workspace", "--json"))
        assert git("-C", branch["cwd"], "branch", "--show-current") == "from-workspace"
        assert git("branch", "--show-current") == "main"
    print("PASS: scoped worktree CLI, live branches, Git refs, retained changes and restart receipts")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        exercise(Path(sys.argv[1]).resolve(), Path(directory).resolve())
