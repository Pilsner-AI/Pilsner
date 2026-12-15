#!/usr/bin/env python3
"""Create and archive workspaces through the real MCP stdio companion."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost

from mcp_workspace_journey import TOOLS


def exercise(binary: Path, root: Path) -> None:
    home = root / "host"
    source = root / "repo"
    origin = root / "origin.git"
    outside = root / "outside"
    source.mkdir()
    outside.mkdir()
    (source / "child").mkdir()
    (source / "escape").symlink_to(outside, target_is_directory=True)
    home.mkdir(mode=0o700)
    provider = Path(__file__).resolve().parents[1] / "apps/workspace/scripts/test-support/options-provider.py"
    config = {
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": sys.executable, "args": ["-B", str(provider), str(root)], "probe": True},
            **{name: {"disabled": True} for name in ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }
    config_path = home / "config.json"
    config_path.write_text(json.dumps(config), encoding="utf-8")
    env = {key: val for key, val in os.environ.items() if key in {"PATH", "LANG", "TMPDIR"}}
    env.update(HOME=str(root), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

    def run(*argv, stdin=None, cmd_env=env):
        reply = subprocess.run(
            argv, cwd=root, env=cmd_env, input=stdin, capture_output=True, text=True, timeout=25,
        )
        assert reply.returncode == 0, (argv, reply.stderr)
        return reply.stdout

    def git(*args):
        return run("git", "-C", source, *args).strip()

    def cli(*args):
        return json.loads(run(binary, "--home", home, "--json", *args))

    def rpc(action, **args):
        return cli("rpc", action, json.dumps(args))

    def mcp(method, params, scope=None, agent=None):
        batch = [
            {"id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": {"name": "worktree-fixture", "version": "1"},
            }},
            {"method": "notifications/initialized"},
            {"id": 2, "method": method, "params": params},
        ]
        lines = run(
            binary.with_name("pilsner-mcp"), "--home", home, "--cli", binary,
            *(["--workspace-id", scope] if scope else []),
            *(["--agent-id", agent] if agent else []),
            stdin="".join(json.dumps({"jsonrpc": "2.0", **request}) + "\n" for request in batch),
        )
        replies = [json.loads(line) for line in lines.splitlines()]
        assert [reply["id"] for reply in replies] == [1, 2], replies
        return replies[1]

    def tool(name, scope=None, agent=None, fail=False, **args):
        reply = mcp("tools/call", {"name": name, "arguments": args}, scope, agent)
        errored = "error" in reply or reply["result"]["isError"]
        assert errored == fail, (name, args, reply)
        if not errored:
            return reply["result"]["structuredContent"]

    def commit(message):
        git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-m", message)

    run("git", "init", "--bare", "-b", "main", origin)
    git("init", "-b", "main")
    git("remote", "add", "origin", origin)
    (source / "tracked").write_text("cached remote\n", encoding="utf-8")
    (source / "paseo.json").write_text(
        json.dumps({"worktree": {"setup": "touch mcp-setup-ran"}}), encoding="utf-8",
    )
    (source / ".gitignore").write_text("/fixture.local\n", encoding="utf-8")
    (source / ".worktreeinclude").write_text("fixture.local\n", encoding="utf-8")
    git("add", "tracked", "paseo.json", ".gitignore", ".worktreeinclude")
    commit("remote base")
    git("push", "origin", "HEAD:refs/heads/main")
    (source / "tracked").write_text("original\n", encoding="utf-8")
    git("add", "tracked")
    commit("local base")
    git("branch", "existing")

    (source / "fixture.local").write_text("ignored local data\n", encoding="utf-8")
    refs = {"github": (10, "refs/pull/10/head"), "gitlab": (11, "refs/merge-requests/11/head")}
    changes = {}
    for forge, (number, ref) in refs.items():
        git("switch", "--detach", "refs/remotes/origin/main")
        (source / "tracked").write_text(f"{forge} change {number}\n", encoding="utf-8")
        (source / "paseo.json").write_text(
            json.dumps({"worktree": {"setup": "touch mcp-change-setup-ran"}}), encoding="utf-8",
        )
        git("add", "tracked", "paseo.json")
        commit(f"{forge} change")
        changes[forge] = git("rev-parse", "HEAD")
        git("push", "origin", f"HEAD:{ref}")
        git("switch", "main")

    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
        listed = mcp("tools/list", {})["result"]["tools"]
        by_name = {row["name"]: row for row in listed}
        assert TOOLS | {"create_workspace", "archive_workspace"} <= by_name.keys()
        create_schema = by_name["create_workspace"]["inputSchema"]
        assert create_schema["required"] == ["isolation"]
        props = create_schema["properties"]
        assert props["prNumber"] == {"type": "integer", "minimum": 1, "maximum": 2**53 - 1}
        assert set(props["forge"]["enum"]) == {"github", "gitlab", "gitea", "forgejo", "codeberg"}
        assert by_name["archive_workspace"]["inputSchema"]["required"] == ["workspaceId"]
        create_args = {
            "isolation": "local", "path": str(source), "title": " Fixture ",
            "background": True, "metadata": {"notes": {"area": "mcp"}, "ignored": None},
            "idempotencyKey": "adopt-source",
        }
        local = tool("create_workspace", **create_args)
        anchor = local["workspaceId"]
        assert local == {
            "workspaceId": anchor, "projectId": local["projectId"], "cwd": str(source),
            "kind": "local_checkout", "isolation": "local", "background": True, "title": "Fixture",
            "metadata": {"notes": {"area": "mcp"}},
        }, local
        count_before = len(rpc("project.list"))
        tool("create_workspace", fail=True, **{**create_args, "path": str(outside)})
        assert len(rpc("project.list")) == count_before
        assert tool("create_workspace", **create_args) == local
        config["trustedWorkspaces"] = [anchor]
        config_path.write_text(json.dumps(config), encoding="utf-8")
        assert cli("daemon", "reload")["reloaded"]
        tool("create_workspace", fail=True, isolation="local", path=str(source / "absent"))
        assert not (source / "absent").exists()
        tool("create_workspace", fail=True, scope=anchor, isolation="local", path="escape")
        tool("create_workspace", fail=True, scope=anchor, isolation="local", path="../outside")
        tool("create_workspace", fail=True, scope=anchor, isolation="local", branchName="bad")
        with_child = tool("create_workspace", scope=anchor, isolation="local", path="child")
        assert with_child["parentWorkspaceId"] == anchor and with_child["background"]
        assert with_child["projectId"] == local["projectId"]
        assert with_child["cwd"] == str(source / "child")

        args = {
            "isolation": "worktree", "branchName": "test/mcp", "baseBranch": "refs/heads/main",
            "worktreeSlug": "test-mcp", "title": "Worktree", "metadata": {"issue": 23},
            "idempotencyKey": "branch-off",
        }
        worktree = tool("create_workspace", scope=anchor, **args)
        wid = worktree["workspaceId"]
        checkout = Path(worktree["cwd"])
        assert checkout != source and checkout.is_dir()
        assert (checkout / "tracked").read_text(encoding="utf-8") == "original\n"
        assert not (checkout / "mcp-setup-ran").exists()
        assert worktree["parentWorkspaceId"] == anchor and worktree["kind"] == "worktree"
        assert worktree["background"] and worktree["metadata"] == {"issue": 23}
        assert worktree["projectId"] == local["projectId"]
        assert git("branch", "--show-current") == "main"
        assert run("git", "-C", checkout, "branch", "--show-current").strip() == "test/mcp"
        assert git("worktree", "list", "--porcelain").count("worktree ") == 2
        assert tool("create_workspace", scope=anchor, **args) == worktree
        tool("create_workspace", fail=True, scope=anchor, **{**args, "branchName": "another"})
        assert git("worktree", "list", "--porcelain").count("worktree ") == 2

        existing = tool("create_workspace", isolation="worktree", projectId=local["projectId"],
                        mode="checkout-branch", branch="existing", background=False)
        assert not existing["background"]
        assert run("git", "-C", existing["cwd"], "branch", "--show-current").strip() == "existing"
        cached = tool("create_workspace", isolation="worktree", path=str(source),
                      branchName="cached", baseBranch="main")
        assert (Path(cached["cwd"]) / "tracked").read_text(encoding="utf-8") == "cached remote\n"
        assert git("worktree", "list", "--porcelain").count("worktree ") == 4

        pr_args = {"isolation": "worktree", "mode": "checkout-pr"}
        for invalid in (
            {}, {"prNumber": 0}, {"prNumber": -1}, {"prNumber": 1.25}, {"prNumber": True},
            {"prNumber": 2**53}, {"prNumber": 10, "forge": "unknown"},
            {"prNumber": 10, "isolation": "local"}, {"prNumber": 10, "branch": "existing"},
            {"prNumber": 10, "branchName": "test/mcp"}, {"prNumber": 10, "baseBranch": "main"},
        ):
            reply = mcp("tools/call", {"name": "create_workspace",
                        "arguments": {**pr_args, **invalid}}, scope=anchor)
            assert reply.get("error", {}).get("code") == -32602, (invalid, reply)
        tool("create_workspace", fail=True, scope=anchor, **pr_args, forge="github", prNumber=404)
        assert git("worktree", "list", "--porcelain").count("worktree ") == 4
        original_branches = git("for-each-ref", "--format=%(refname) %(objectname)", "refs/heads")
        pr_results = []
        for forge, (number, _) in refs.items():
            request = dict(pr_args, forge=forge, prNumber=number, idempotencyKey=f"checkout-{forge}")
            result = tool("create_workspace", scope=anchor, **request)
            path = Path(result["cwd"])
            assert result["parentWorkspaceId"] == anchor and result["kind"] == "worktree"
            assert result["projectId"] == local["projectId"] and result["background"]
            assert run("git", "-C", path, "branch", "--show-current").strip() == ""
            assert run("git", "-C", path, "rev-parse", "HEAD").strip() == changes[forge]
            assert (path / "tracked").read_text(encoding="utf-8") == f"{forge} change {number}\n"
            assert not (path / "mcp-change-setup-ran").exists()
            assert not (path / "fixture.local").exists()
            pr_results.append((request, result))
        assert git("for-each-ref", "--format=%(refname) %(objectname)", "refs/heads") == original_branches
        assert git("branch", "--show-current") == "main"
        assert (source / "tracked").read_text(encoding="utf-8") == "original\n"
        assert not (source / "mcp-change-setup-ran").exists()
        assert (source / "fixture.local").read_text(encoding="utf-8") == "ignored local data\n"

        # A replay uses the original receipt even after the forge ref moves.
        github_ref = refs["github"][1]
        git("push", "--force", "origin", f"{changes['gitlab']}:{github_ref}")
        changed_args, changed = pr_results[0]
        assert tool("create_workspace", scope=anchor, **changed_args) == changed
        tool("create_workspace", fail=True, scope=anchor, **{**changed_args, "prNumber": 11})
        assert run("git", "-C", changed["cwd"], "rev-parse", "HEAD").strip() == changes["github"]
        assert git("worktree", "list", "--porcelain").count("worktree ") == 6

        first_agent = rpc("agent.create", provider="codex", workspaceId=wid, title="Restored")["id"]
        second_agent = rpc("agent.create", provider="codex", workspaceId=wid, title="Independent")["id"]
        rpc("agent.archive", id=second_agent)
        tool("create_workspace", fail=True, scope=anchor, agent=first_agent, isolation="local")
        (checkout / "tracked").write_text("dirty\n", encoding="utf-8")
        (checkout / "untracked").write_text("retain me\n", encoding="utf-8")
        tool("archive_workspace", fail=True, scope=anchor, workspaceId=wid)
        tool("archive_workspace", fail=True, scope=wid, force=True, workspaceId=wid)
        assert not rpc("agent.get", id=first_agent)["archived"]
        archive_args = {"workspaceId": wid, "idempotencyKey": "archive-worktree"}
        archived = tool("archive_workspace", scope=wid, agent=first_agent, **archive_args)
        assert archived["archivedAgentIds"] == [first_agent], archived
        assert not archived["removedDirectory"] and archived["directoryLeftBehind"]["path"] == str(checkout)
        assert rpc("agent.get", id=first_agent)["archived"]
        assert (checkout / "tracked").read_text(encoding="utf-8") == "dirty\n"

        daemon.restart()
        assert tool("create_workspace", **create_args) == local
        assert tool("archive_workspace", scope=wid, agent=first_agent, **archive_args) == archived
        assert tool("create_workspace", scope=anchor, **args) == worktree
        tool("archive_workspace", fail=True, scope=wid, workspaceId=wid)
        rpc("workspace.restore", id=wid)
        assert not rpc("agent.get", id=first_agent)["archived"]
        assert rpc("agent.get", id=second_agent)["archived"]
        assert tool("archive_workspace", scope=wid, agent=first_agent, **archive_args) == archived
        assert not rpc("agent.get", id=first_agent)["archived"]
        assert tool("create_workspace", scope=anchor, **args) == worktree
        assert (checkout / "untracked").read_text(encoding="utf-8") == "retain me\n"
        for request, result in pr_results:
            assert tool("create_workspace", scope=anchor, **request) == result
            assert run("git", "-C", result["cwd"], "rev-parse", "HEAD").strip() == changes[request["forge"]]
        assert git("worktree", "list", "--porcelain").count("worktree ") == 6
        print("MCP workspace actions: scope, Git isolation, change checkout, archive and restart receipts passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-mcp-workspaces-") as temp:
        exercise(Path(sys.argv[1]).resolve(), Path(temp))
