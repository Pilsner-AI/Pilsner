#!/usr/bin/env python3
"""Qualify directory paging, visibility and scoped workspace views."""
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost


def exercise(binary, root):
    home, checkout = root / "home", root / "Shared root"
    home.mkdir(mode=0o700)
    checkout.mkdir()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("codex", "claude", "opencode", "omp", "pi", "copilot")},
    }))
    env = {key: os.environ[key] for key in ("PATH", "LANG", "TMPDIR") if key in os.environ}
    env.update(HOME=str(root), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

    def call(*args, fail=False, **launch):
        result = subprocess.run([binary, "--home", home, *args], env={**env, **launch},
                                cwd=checkout, text=True, capture_output=True, timeout=70)
        assert (result.returncode != 0) == fail, (args, result.stderr)
        return result.stderr if fail else result.stdout

    def view(*args, **opts):
        return json.loads(call("workspace", "ls", "--json", *args, **opts))

    with FixtureHost(binary, home, env) as host:
        host.start()
        assert view() == []
        visible = json.loads(call("workspace", "create", "--name", "Visible", "--json"))
        hidden = json.loads(call("workspace", "create", "--name", "Hidden", "--background", "--json"))
        project = visible["projectId"]
        call("project", "rename", project, "Shared label")
        assert view() == [{"workspaceId": visible["id"], "project": "Shared label", "name": "Visible",
                           "isolation": "local", "cwd": str(checkout), "status": "done", "background": False}]
        assert "BACKGROUND" not in call("workspace", "ls")
        assert "BACKGROUND" in call("workspace", "ls", "--background")
        hidden_env = {"PILSNER_WORKSPACE_ID": hidden["id"]}
        assert view(**hidden_env) == []
        selected = view("--background", **hidden_env)
        assert len(selected) == 1 and selected[0]["workspaceId"] == hidden["id"] and selected[0]["background"]
        assert view(fail=True, PILSNER_WORKSPACE_ID="missing")["error"]["code"] == "WORKSPACE_LIST_FAILED"
        assert view(fail=True, PILSNER_AGENT_SERVER_ID="different", **hidden_env)["error"]
        legacy = json.loads(call("workspace", "archive", hidden["id"], "--json"))
        assert set(legacy) == {"archived", "archivedAt"} and legacy["archived"]
        assert legacy["archivedAt"] and checkout.is_dir()
        assert view("--archived") == json.loads(call("workspace", "list", "--archived", "--json"))
        assert view("--archived")[0]["id"] == hidden["id"]
        host.stop()
        with sqlite3.connect(home / "data/pilsner.db") as db:
            db.executemany("""INSERT INTO workspaces(id,project_id,name,cwd,kind,metadata)
                              VALUES (?,?,?,?,'directory',?)""",
                           [(f"wks_page_{i:04}", project, f"Page {i}", str(checkout),
                             '{"metadata":{"notForDisplay":"private-fixture"}}') for i in range(401)])
        db.close()
        host.start()
        paged = view()
        assert len(paged) == len({row["workspaceId"] for row in paged}) == 402
        assert "private-fixture" not in json.dumps(paged)
        assert call("workspace", "ls", "-q").splitlines() == [row["workspaceId"] for row in paged]
        assert json.loads(call("workspace", "ls", "-o", "yaml").removeprefix("---\n")) == paged
        assert len(view("--background")) == 402
        create = ("workspace", "create", "--isolation", "local", "--title", "New child")
        child = json.loads(call(*create, "--path", str(checkout), "--key", "local-child", "--json"))
        assert child["name"] == "New child" and child["isolation"] == "local"
        assert child["project"] == "Shared label" and child["cwd"] == str(checkout)
        assert call(*create, "--path", str(checkout), "--key", "local-child", "-q").strip() == child["workspaceId"]
        binding = {"PILSNER_WORKSPACE_ID": visible["id"]}
        call(*create, "--path", str(root), fail=True, **binding)
        call(*create, "--new-branch", "invalid", fail=True)
        call(*create, "--branch", "invalid", fail=True)
        call(*create, "--mode", "checkout-pr", "--pr-number", "12", fail=True)
        call(*create, "--path", str(checkout), str(root), fail=True)
        call(*create, "--background", "--no-background", fail=True)
        assert len(view("--background")) == 403
        parent = json.loads(call(*create, "--background", "--json"))
        binding = {"PILSNER_WORKSPACE_ID": parent["workspaceId"]}
        inherited = json.loads(call(*create, "--json", **binding))
        shown = json.loads(call(*create, "--no-background", "--json", **binding))
        assert parent["background"] and inherited["background"] and not shown["background"]
        assert view("--background", **binding) == [parent]

        repo = root / "Archive repository"
        repo.mkdir()

        def git(*args):
            return subprocess.check_output(["git", "-C", repo, *args], env=env,
                                           text=True, timeout=30).strip()

        git("init", "-q", "-b", "main")
        git("config", "user.name", "Fixture")
        git("config", "user.email", "fixture@example.invalid")
        (repo / "tracked").write_text("original\n")
        git("add", "tracked")
        git("commit", "-qm", "initial")
        call("workspace", "create", str(repo), "--json")
        tree = json.loads(call("workspace", "create", "--path", str(repo), "--isolation",
                               "worktree", "--new-branch", "archive-fixture", "--base", "main",
                               "--format", "json"))
        wid = tree["workspaceId"]
        path = Path(tree["cwd"])
        (path / "tracked").write_text("dirty\n")
        (path / "retained.local").write_text("untracked\n")
        assert path.is_dir() and path != repo
        assert git("-C", path, "branch", "--show-current") == "archive-fixture"

        def archived_record(*args, fail=False, **launch):
            return json.loads(call("workspace", "archive", wid, "--format", "json",
                                   *args, fail=fail, **launch))

        assert "outside the launch scope" in archived_record(
            fail=True, PILSNER_WORKSPACE_ID=visible["id"]
        )["error"]["message"]
        assert "different host" in archived_record(
            fail=True, PILSNER_WORKSPACE_ID=wid, PILSNER_AGENT_SERVER_ID="different"
        )["error"]["message"]
        assert "unscoped local owner" in archived_record(
            "--force", fail=True, PILSNER_WORKSPACE_ID=wid
        )["error"]["message"]
        assert not json.loads(call("workspace", "inspect", wid, "--json"))["archived"]

        agent = json.loads(call("rpc", "agent.create",
                                json.dumps({"workspaceId": wid, "provider": "codex"}),
                                "--json"))["id"]
        # No provider is started: seed only the persisted active-state guard.
        with sqlite3.connect(home / "data/pilsner.db") as db:
            db.execute("UPDATE agents SET status='running' WHERE id=?", (agent,))
        scope = {"PILSNER_WORKSPACE_ID": wid, "PILSNER_AGENT_ID": agent}
        try:
            error = archived_record(fail=True, **scope)["error"]
            assert error["code"] == "WORKSPACE_ARCHIVE_FAILED" and "active agents" in error["message"]
            assert not json.loads(call("workspace", "inspect", wid, "--json"))["archived"]
        finally:
            with sqlite3.connect(home / "data/pilsner.db") as db:
                db.execute("UPDATE agents SET status='idle' WHERE id=?", (agent,))
        assert "outside the launch workspace" in archived_record(
            fail=True, PILSNER_WORKSPACE_ID=visible["id"], PILSNER_AGENT_ID=agent
        )["error"]["message"]

        archive = ("workspace", "archive", wid, "--key", "archive-fixture")
        result = archived_record("--key", "archive-fixture", **scope)
        assert result == {
            "workspaceId": wid, "status": "archived", "archivedAt": result["archivedAt"],
            "removedDirectory": False,
            "directoryLeftBehind": {"path": str(path), "reason": "Worktree retained for recovery"},
        }
        assert call(*archive, "--quiet", **scope).strip() == wid
        table = call(*archive, **scope)
        assert "RETAINED PATH" in table and str(path) in table
        assert json.loads(call(*archive, "--json", **scope)) == {
            "archived": True, "archivedAt": result["archivedAt"],
        }
        assert (path / "tracked").read_text() == "dirty\n"
        assert (path / "retained.local").read_text() == "untracked\n"
        assert (repo / "tracked").read_text() == "original\n"
        assert git("-C", path, "branch", "--show-current") == "archive-fixture"
        # Workspace archival cascades to idle agents in the same workspace.
        assert json.loads(call("rpc", "agent.get", json.dumps({"id": agent}), "--json"))["archived"]

        host.restart()
        assert archived_record("--key", "archive-fixture", **scope) == result
        moved = root / "synthetically moved checkout"
        path.rename(moved)
        missing = archived_record("--key", "archive-fixture", **scope)
        assert missing["archivedAt"] == result["archivedAt"]
        assert not missing["removedDirectory"] and "directoryLeftBehind" not in missing
        assert (moved / "tracked").read_text() == "dirty\n"
        assert (moved / "retained.local").read_text() == "untracked\n"
    print("PASS: workspace projections, three directory pages, scoped archive, and retained worktree data")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        exercise(Path(sys.argv[1]).resolve(), Path(directory).resolve())
