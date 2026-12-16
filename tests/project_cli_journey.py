#!/usr/bin/env python3
"""Verify project registration and output against a disposable loopback host."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

from cli_deadlines import cli_timeout


def exercise(binary, root):
    home, plain, checkout = (root / name for name in ("home", "Plain Project", "Repo"))
    home.mkdir(mode=0o700)
    plain.mkdir()
    checkout.mkdir()
    (plain / "original.txt").write_text("keep me\n", encoding="utf-8")
    config = {
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }
    (home / "config.json").write_text(json.dumps(config), encoding="utf-8")
    env = {key: value for key, value in os.environ.items() if key in {"PATH", "LANG", "TMPDIR"}}
    env.update(HOME=str(home), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
    subprocess.run(["git", "init", "-q", str(checkout)], env=env, check=True)

    def call(*args, cwd=plain, ok=True, environment=None):
        proc = subprocess.run([binary, "--home", home, *args], cwd=cwd, env={**env, **(environment or {})},
                              text=True, capture_output=True, timeout=cli_timeout(args, 20))
        assert (proc.returncode == 0) == ok, (args, proc.stdout, proc.stderr)
        return proc

    def decoded(*args, cwd=plain):
        return json.loads(call(*args, cwd=cwd).stdout)

    try:
        call("daemon", "start")
        assert decoded("project", "ls", "--json") == []
        assert decoded("project", "list", "--json") == []
        assert call("-q", "project", "ls").stdout == ""
        created = decoded("--key", "initial-project", "project", "create", "--json")
        assert created["kind"] == "directory" and created["root"] == str(plain)
        row = {"projectId": created["id"], "name": plain.name,
               "kind": "non_git", "path": str(plain)}
        assert decoded("-o", "json", "project", "create", "../Plain Project") == row
        assert decoded("project", "ls", "--json") == [row]
        assert decoded("project", "list", "--json") == [created]
        assert call("-q", "project", "create", ".").stdout == row["projectId"] + "\n"
        assert call("-q", "project", "ls").stdout == row["projectId"] + "\n"

        git = decoded("--key", "initial-repo", "project", "create", "--format", "json", cwd=checkout)
        assert git["path"] == str(checkout) and git["kind"] == "git"
        table = call("project", "ls").stdout
        assert all(value in table for value in ("PROJECT ID", "KIND", plain.name, git["projectId"]))
        yaml = call("project", "ls", "--format", "yaml").stdout
        assert yaml.startswith("---\n") and json.loads(yaml.removeprefix("---\n")) == [row, git]
        assert decoded("workspace", "list", "--json") == []
        assert decoded("project", "rename", row["projectId"], "  Renamed  ", "--json") == {
            "projectId": row["projectId"], "name": "Renamed"}
        assert call("-q", "project", "rename", row["projectId"], "--reset").stdout == row["projectId"] + "\n"
        assert decoded("project", "ls", "--json") == [row, git]

        failure = call("--host", "127.0.0.1:9", "--json", "project", "create", ok=False)
        assert json.loads(failure.stderr)["error"]["code"] == "MISSING_PATH"
        failure = call("--json", "project", "create", "../missing", ok=False)
        assert json.loads(failure.stderr)["error"]["code"] == "PROJECT_CREATE_FAILED"
        failure = call("--host", "127.0.0.1:9", "--json", "project", "delete", row["projectId"], ok=False)
        assert json.loads(failure.stderr)["error"]["code"] == "PROJECT_DELETE_FAILED"
        assert "local owner" in failure.stderr
        kept_workspace = decoded("workspace", "create", "--json", cwd=plain)
        assert decoded("workspace", "inspect", kept_workspace["id"], "--json")["projectId"] == row["projectId"]
        failure = call("--json", "project", "delete", row["projectId"], ok=False)
        assert json.loads(failure.stderr)["error"]["code"] == "PROJECT_DELETE_FAILED"
        assert "workspaces" in failure.stderr
        assert decoded("project", "ls", "--json") == [row, git]
        git_id = git["projectId"]
        scoped = {"PILSNER_AGENT_ID": "agt_fixture", "PILSNER_WORKSPACE_ID": kept_workspace["id"]}
        raw = json.dumps({"projectId": git_id})
        for args in [
            ("--json", "project", "delete", git_id),
            ("rpc", "project.delete", raw),
            ("exec", kept_workspace["id"], "project.delete", raw),
        ]:
            failure = call(*args, ok=False, environment=scoped)
            assert "local owner" in failure.stderr
        assert "local owner" in call("--host", "127.0.0.1:9", "rpc", "project.delete", raw, ok=False).stderr
        assert decoded("project", "ls", "--json") == [row, git]
        removed = {"projectId": git_id, "removedWorkspaceIds": []}
        assert decoded("--key", "remove-repo", "--json", "project", "delete", git_id) == removed
        assert decoded("project", "ls", "--json") == [row]
        assert (checkout / ".git").is_dir()
        call("daemon", "restart")
        assert decoded("--key", "remove-repo", "--json", "project", "delete", git_id) == removed
        replacement = decoded("--format", "json", "project", "create", cwd=checkout)
        assert replacement["projectId"] != git_id
        failure = call("--key", "initial-repo", "--json", "project", "create", cwd=checkout, ok=False)
        assert json.loads(failure.stderr)["error"]["code"] == "PROJECT_CREATE_FAILED"
        assert decoded("--key", "remove-repo", "--json", "project", "delete", git_id) == removed
        call("--key", "remove-repo", "--json", "project", "delete", replacement["projectId"], ok=False)
        assert decoded("project", "ls", "--json") == [row, replacement]
        assert (plain / "original.txt").read_text(encoding="utf-8") == "keep me\n"
        assert (checkout / ".git").is_dir()
        print("PASS: project registration, local empty-project removal, dependency refusal, replay and filesystem preservation")
    finally:
        if (home / "runtime" / "endpoint.json").exists():
            call("daemon", "stop")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    args = parser.parse_args()
    if not args.cli.is_absolute():
        parser.error("binary path must be absolute")
    with tempfile.TemporaryDirectory(prefix="project-cli-") as directory:
        exercise(args.cli.resolve(strict=True), Path(directory))
