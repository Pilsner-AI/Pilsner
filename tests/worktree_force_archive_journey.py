#!/usr/bin/env python3
"""Move only explicitly selected managed checkouts and preserve their data."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


def exercise(binary, root):
    home, repo = root / "host", root / "repo"
    home.mkdir(mode=0o700)
    repo.mkdir()
    (home / "config.json").write_text('{"listen":"127.0.0.1:0"}')
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    def git(cwd, *args):
        return subprocess.check_output(["git", "-C", cwd, "-c", "user.name=Fixture",
                                        "-c", "user.email=fixture@example.invalid",
                                        "-c", "commit.gpgsign=false", *args],
                                       env=env, text=True, timeout=20).strip()

    def cli(*args, fail=None, extra=None, mode=("--format", "json")):
        reply = subprocess.run([binary, "--home", home, *mode, *args], cwd=repo,
                               env={**env, **(extra or {})}, text=True, capture_output=True,
                               timeout=35)
        if fail:
            assert reply.returncode != 0 and fail in reply.stderr, reply
            return
        assert reply.returncode == 0, reply
        return json.loads(reply.stdout)

    git(repo, "init", "-b", "main")
    (repo / "tracked").write_text("original\n")
    (repo / ".gitignore").write_text("ignored\n")
    git(repo, "add", ".")
    git(repo, "commit", "-m", "fixture")
    with FixtureHost(binary, home, env) as daemon:
        daemon.start()

        def inspect(workspace):
            listen = json.loads(daemon.endpoint.read_text())["listen"]
            credential = (home / "runtime/local-credential").read_text().strip()
            with Wire(listen, credential, "retained-recovery-owner") as wire:
                wire.send("workspace.recovery.inspect.request", requestId="retained-inspect",
                          workspaceId=workspace)
                return wire.receive("workspace.recovery.inspect.response", "retained-inspect")["state"]

        local = cli("workspace", "create", "--path", repo)
        cli("workspace", "archive", local["workspaceId"], "--force", fail="unmanaged")
        assert (repo / "tracked").read_text() == "original\n"
        for name, by_workspace in (("force-tree", False), ("force-workspace", True)):
            row = cli("workspace", "create", "--path", repo, "--isolation", "worktree",
                      "--mode", "branch-off", "--new-branch", name)
            source = Path(row["cwd"])
            (source / "tracked").write_text("staged\n")
            git(source, "add", "tracked")
            (source / "tracked").write_text("edited\n")
            (source / "scratch").write_text("untracked\n")
            (source / "ignored").write_text("ignored\n")
            if by_workspace:
                args = ("workspace", "archive", row["workspaceId"], "--force", "--key", name)
            else:
                args = ("worktree", "archive", name, "--force", "--key", name)
            cli(*args, fail="unscoped local owner",
                extra={"PILSNER_WORKSPACE_ID": local["workspaceId"]})
            assert source.exists()
            result = cli(*args)
            retained = Path(result["directoryLeftBehind"]["path"])
            assert result["removedDirectory"] and not source.exists()
            assert retained.parent == source.parent
            assert (retained / "tracked").read_text() == "edited\n"
            assert (retained / "scratch").read_text() == "untracked\n"
            assert (retained / "ignored").read_text() == "ignored\n"
            assert git(retained, "branch", "--show-current") == name
            assert cli(*args) == result
            assert git(retained, "show", ":tracked") == "staged"
            state = inspect(row["workspaceId"])
            assert state["kind"] == "recoverable" and state["action"] == "restore", state
            assert state["branch"] == name, state
            missing = retained.with_name(retained.name + "-missing")
            retained.rename(missing)
            try:
                state = inspect(row["workspaceId"])
                assert state["kind"] == "unavailable", state
            finally:
                missing.rename(retained)
            admin_link = retained / ".git"
            backup_link = retained / ".git-link-fixture"
            admin_link.rename(backup_link)
            try:
                admin_link.write_text("gitdir: /no-such-checkout-fixture\n")
                state = inspect(row["workspaceId"])
                assert state["kind"] == "unavailable", state
            finally:
                backup_link.replace(admin_link)
            cli("workspace", "create", "--path", retained, fail="reserved")
            # Even raw local registration cannot treat a retained checkout as another project.
            cli("rpc", "project.create", json.dumps({"cwd": str(retained)}), fail="reserved",
                mode=("--json",))
            source.mkdir()
            (source / "collision").write_text("independent contents\n")
            state = inspect(row["workspaceId"])
            assert state["kind"] == "unavailable" and state["reason"] == "occupied", state
            daemon.restart()
            cli("workspace", "restore", row["workspaceId"], fail="occupied", mode=("--json",))
            assert (source / "collision").read_text() == "independent contents\n"
            assert (retained / "ignored").read_text() == "ignored\n"
            (source / "collision").unlink()
            source.rmdir()
            restored = cli("workspace", "restore", row["workspaceId"], mode=("--json",))
            assert restored["archived"] is False and not retained.exists()
            assert cli("workspace", "restore", row["workspaceId"], mode=("--json",)) == restored
            assert git(source, "show", ":tracked") == "staged"
            assert git(source, "branch", "--show-current") == name
            assert (source / "tracked").read_text() == "edited\n"
            assert (source / "scratch").read_text() == "untracked\n"
            assert (source / "ignored").read_text() == "ignored\n"
        assert git(repo, "branch", "--show-current") == "main"
    print("PASS: managed retirement and restore preserve mixed Git changes across collision and restart")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-worktree-force-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
