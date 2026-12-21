#!/usr/bin/env python3
"""Read and refresh checkout facts with both pinned SDKs on a loopback daemon."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from mcp_fixture import FixtureHost

PRIVATE = "fixture-unreachable-origin-password"
NETWORK_GUARD = r"""
from pathlib import Path
import os
import sys

args = iter(sys.argv[1:])
for arg in args:
    if arg in ("-c", "-C", "--git-dir", "--work-tree"):
        next(args, None)
    elif not arg.startswith("-"):
        if arg in ("fetch", "pull", "push", "ls-remote", "clone"):
            with Path(os.environ["CHECKOUT_FIXTURE_NETWORK_LOG"]).open("a") as log:
                log.write(arg + "\n")
            raise SystemExit("Network Git is disabled in this fixture")
        break
os.execv("/usr/bin/git", ["/usr/bin/git", *sys.argv[1:]])
"""


def exercise(binary, root, sdk):
    home, shims, local, safe, bad, publish = (
        root / name for name in ("home", "shims", "local", "safe", "bad", "publish"))
    for path in (home, shims, local, safe, bad, publish):
        path.mkdir(mode=0o700)
    guard = shims / "git"
    guard.write_text("#!/usr/bin/python3\n" + NETWORK_GUARD, encoding="utf-8")
    guard.chmod(0o700)
    audit = root / "network-attempts"
    env = {
        "HOME": str(home), "TMPDIR": str(root), "PATH": str(shims) + os.pathsep + os.defpath,
        "LANG": "C.UTF-8", "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_TERMINAL_PROMPT": "0", "CHECKOUT_FIXTURE_NETWORK_LOG": str(audit),
    }
    config = home / "config.json"
    config.write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
        "forge": {"allowNetwork": False, "allowWrites": False, "git": "/usr/bin/git"},
    }), encoding="utf-8")
    config.chmod(0o600)

    def git(cwd, *args):
        return subprocess.check_output(
            [guard, "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgSign=false", *args],
            cwd=cwd, env=env, text=True, timeout=20,
        ).strip()

    def commit(cwd, filename):
        (cwd / filename).write_text(filename + "\n", encoding="utf-8")
        git(cwd, "add", "--", filename)
        git(cwd, "commit", "-qm", filename)
        return git(cwd, "rev-parse", "HEAD")

    for path in (local, safe, bad, publish):
        git(path, "init", "-q", "--initial-branch=main")
        git(path, "config", "user.name", "Checkout Fixture")
        git(path, "config", "user.email", "fixture@example.invalid")
        commit(path, "root.txt")
    for path in (safe, publish):
        git(path, "remote", "add", "origin", "https://github.com/fixture/demo.git")
        git(path, "update-ref", "refs/remotes/origin/main", "refs/heads/main")
        git(path, "symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main")
    git(bad, "remote", "add", "origin",
        f"https://fixture:{PRIVATE}@unreachable.invalid/fixture/demo.git")
    git(safe, "switch", "-qc", "release", "main")
    commit(safe, "release.txt")
    git(safe, "switch", "-qc", "synthetic-remote", "main")
    origin_tip = commit(safe, "remote-change.txt")
    git(safe, "update-ref", "refs/remotes/origin/review", origin_tip)
    git(safe, "switch", "-qc", "feature/status", "main")
    commit(safe, "local-change.txt")
    git(safe, "branch", "--set-upstream-to=origin/review")

    def cli(*args):
        proc = subprocess.run([binary, "--home", home, "--json", *args], cwd=safe,
                              env=env, timeout=60, capture_output=True, text=True)
        assert proc.returncode == 0, (args, proc.stderr)
        return json.loads(proc.stdout)

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        registrations = {path: cli("workspace", "create", path)["id"]
                         for path in (local, safe, bad, publish)}
        project = cli("workspace", "inspect", registrations[safe])["projectId"]
        managed = cli("workspace", "create", "--isolation", "worktree", "--project", project,
                      "--new-branch", "feature/stored", "--worktree-slug", "status-fixture",
                      "--base", "refs/heads/release")
        stored = Path(managed["cwd"])
        assert stored.is_relative_to(home) and managed["isolation"] == "worktree"
        commit(stored, "managed-change.txt")
        credential = (home / "runtime/local-credential").read_text().strip()
        fixture = root / "fixture.json"
        fixture.write_text(json.dumps({
            "local": str(local), "safe": str(safe), "bad": str(bad), "publish": str(publish),
            "stored": str(stored), "tip": origin_tip, "private": PRIVATE,
        }), encoding="utf-8")
        node = shutil.which("node")
        assert node, "Pinned SDK qualification requires Node"
        subprocess.run([node, Path(__file__).with_name("checkout_status_codec.mjs"),
                        *sdk, endpoint["listen"], fixture],
                       env={**env, "CHECKOUT_FIXTURE_CREDENTIAL": credential}, timeout=180, check=True)
        assert not audit.exists(), "The fixture attempted a network Git command"
        assert git(safe, "rev-parse", "refs/remotes/origin/review") == origin_tip
        assert git(safe, "branch", "--show-current") == "feature/status"
        assert not git(safe, "status", "--porcelain=v1")
        assert PRIVATE not in host.log.read_text(), "Daemon logs exposed the origin marker"
    print("PASS: both pinned clients read and refreshed guarded cached checkout facts offline")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", type=Path, nargs=3, required=True,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-checkout-status-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(),
                 [path.resolve(strict=True) for path in args.sdk])
