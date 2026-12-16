#!/usr/bin/env python3
"""Exercise worktree recipes for agent runs with synthetic Git and Codex."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost
from prompt_journey import PNG


def exercise(binary, root):
    home, repo, origin, elsewhere = (root / name for name in ("home", "repo", "origin.git", "elsewhere"))
    for path in (home, repo, elsewhere):
        path.mkdir(mode=0o700)
    (root / "image.png").write_bytes(PNG)
    provider = Path(__file__).resolve().with_name("prompt_provider.py")
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": sys.executable, "probe": False,
                      "args": ["-B", str(provider), str(root)]},
            **{name: {"disabled": True}
               for name in ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }), encoding="utf-8")
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}

    def git(*args):
        return subprocess.check_output(["git", *args], cwd=repo, env=env,
                                       text=True, timeout=30).strip()

    def call(*args, scope=None, fail=False):
        reply = subprocess.run([binary, "--home", home, *args], cwd=elsewhere,
                               env={**env, **(scope or {})}, text=True,
                               capture_output=True, timeout=60)
        if fail:
            assert reply.returncode != 0 and not reply.stdout.strip() and reply.stderr, (args, reply)
            return reply.stderr
        assert reply.returncode == 0 and not reply.stderr, (args, reply)
        return json.loads(reply.stdout)

    def raw(*args, **options):
        return call("--json", *args, **options)

    def run(*args, **options):
        return call("--format", "json", *args, **options)

    def prompts():
        journal = root / "native.jsonl"
        return [json.loads(line)["prompt"] for line in journal.read_text().splitlines()] if journal.exists() else []

    def snapshot():
        return (
            sorted(row["id"] for row in raw("agent", "list")),
            sorted((row["id"], row["cwd"]) for row in raw("workspace", "list")),
            git("worktree", "list", "--porcelain"),
            git("for-each-ref", "--format=%(refname) %(objectname)"),
            prompts(),
        )

    def created(receipt, *, parent=None):
        assert receipt["status"] == "completed" and receipt["provider"] == "codex", receipt
        agent = raw("rpc", "agent.get", json.dumps({"id": receipt["agentId"]}))
        assert agent.get("parentId") == parent, agent
        workspace = raw("workspace", "inspect", agent["workspaceId"])
        assert workspace["cwd"] == receipt["cwd"], (workspace, receipt)
        return Path(workspace["cwd"]), workspace["id"]

    git("init", "-q", "-b", "main")
    git("init", "-q", "--bare", origin)
    git("remote", "add", "origin", origin)
    git("config", "user.email", "fixture@example.invalid")
    git("config", "user.name", "Fixture")
    tracked = repo / "tracked"
    tracked.write_text("pull request revision\n")
    git("add", "tracked")
    git("commit", "-qm", "initial")
    pr_head = git("rev-parse", "HEAD")
    git("push", "-q", "origin", "HEAD:refs/heads/main", "HEAD:refs/pull/42/head")
    tracked.write_text("local main revision\n")
    git("commit", "-qam", "local main")
    main = git("rev-parse", "HEAD")
    git("branch", "existing")

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        anchor = raw("workspace", "create", repo)["id"]
        outsider = raw("workspace", "create", elsewhere)["id"]
        caller = raw("rpc", "agent.create", json.dumps({
            "workspaceId": anchor, "provider": "codex", "title": "Isolation caller",
        }))["id"]
        scope = {"PILSNER_AGENT_ID": caller, "PILSNER_WORKSPACE_ID": anchor,
                 "PILSNER_AGENT_SERVER_ID": endpoint["serverId"]}
        isolate = ("--new-workspace", "worktree")
        before = snapshot()
        for flags, inherited in [
            (("--cwd", repo, "--new-workspace", "local", "--worktree", "conflict"), None),
            (("--cwd", repo, *isolate, "--worktree-mode", "checkout-branch"), None),
            (("--cwd", repo, *isolate, "--worktree-mode", "checkout-pr",
              "--branch", "existing", "--pr-number", "42"), None),
            (("--cwd", repo, *isolate, "--worktree-mode", "branch-off",
              "--new-branch", "invalid", "--forge", "github"), None),
            (("--workspace", anchor, "--new-workspace", "local"), None),
            (("--cwd", repo, "--worktree", "scope-cwd"), scope),
            (("--worktree", "scope-worktree"), scope),
            (("--new-workspace", "local"), scope),
            (("--workspace", outsider, "--worktree", "scope-other"), scope),
            (("--worktree", "scope-wrong-host"), {**scope, "PILSNER_AGENT_SERVER_ID": "wrong-host"}),
        ]:
            run("run", *flags, "Must never launch", scope=inherited, fail=True)
            assert snapshot() == before

        args = ("--key", "isolation-fixture", "run", "--cwd", repo, *isolate,
                "--worktree-mode", "branch-off", "--new-branch", "feature/a",
                "--worktree-slug", "sample", "--base", "refs/heads/main")
        first = run(*args, "Run from explicit base")
        worktree, first_workspace = created(first)
        assert worktree.name == "sample" and first_workspace != anchor
        assert git("-C", worktree, "branch", "--show-current") == "feature/a"
        assert git("-C", worktree, "rev-parse", "HEAD") == main
        assert (worktree / "tracked").read_text() == "local main revision\n"
        one = snapshot()
        assert run(*args, "Run from explicit base") == first
        assert snapshot() == one
        host.restart()
        assert run(*args, "Run from explicit base") == first
        assert snapshot() == one
        run(*args, "Changed input for same key", fail=True)
        assert snapshot() == one
        run("--key", "isolation-fixture", "run", "--cwd", repo, "--worktree", "different",
            "Run from explicit base", fail=True)
        assert snapshot() == one

        short = run("agent", "run", "--cwd", repo, "--worktree", "short-form", "Run from shorthand")
        path, ident = created(short)
        assert path.name == "short-form" and ident not in (first_workspace, anchor)

        branch = run("run", "--cwd", repo, *isolate, "--worktree-mode", "checkout-branch",
                     "--branch", "existing", "Run from existing branch")
        path, _ = created(branch)
        assert git("-C", path, "branch", "--show-current") == "existing"
        assert git("-C", path, "rev-parse", "HEAD") == main

        pull = run("run", "--cwd", repo, *isolate, "--worktree-mode", "checkout-pr",
                   "--pr-number", "42", "--forge", "github", "Run from local PR ref")
        path, _ = created(pull)
        assert git("-C", path, "branch", "--show-current") == ""
        assert git("-C", path, "rev-parse", "HEAD") == pr_head
        assert (path / "tracked").read_text() == "pull request revision\n"

        count = git("worktree", "list", "--porcelain").count("worktree ")
        assert count == 5
        local = run("run", "--cwd", repo, "--new-workspace", "local", "Run in a new local workspace")
        path, local_workspace = created(local)
        assert path == repo and local_workspace != anchor
        assert git("worktree", "list", "--porcelain").count("worktree ") == count
        assert git("branch", "--show-current") == "main"
        assert tracked.read_text() == "local main revision\n" and not git("status", "--porcelain")
        assert prompts() == [
            "Run from explicit base", "Run from shorthand", "Run from existing branch",
            "Run from local PR ref", "Run in a new local workspace",
        ]
    print("PASS: worktree and local run recipes, restart replay, bound scope, and side-effect-free rejection")


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-agent-run-isolation-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
