#!/usr/bin/env python3
"""Create and archive workspaces through the real MCP stdio companion."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from mcp_workspace_journey import TOOLS


def exercise(binary: Path, root: Path) -> None:
    home = root / "host"
    source = root / "repo"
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

    git("init", "-b", "main")
    (source / "tracked").write_text("cached remote\n", encoding="utf-8")
    (source / "paseo.json").write_text(
        json.dumps({"worktree": {"setup": "touch mcp-setup-ran"}}), encoding="utf-8",
    )
    git("add", "tracked", "paseo.json")
    commit("remote base")
    git("update-ref", "refs/remotes/origin/main", git("rev-parse", "HEAD"))
    (source / "tracked").write_text("original\n", encoding="utf-8")
    git("add", "tracked")
    commit("local base")
    git("branch", "existing")

    cli("daemon", "start")
    try:
        listed = mcp("tools/list", {})["result"]["tools"]
        by_name = {row["name"]: row for row in listed}
        assert TOOLS | {"create_workspace", "archive_workspace"} <= by_name.keys()
        assert by_name["create_workspace"]["inputSchema"]["required"] == ["isolation"]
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

        tool("create_workspace", fail=True, scope=anchor, isolation="worktree", mode="checkout-pr", prNumber=10)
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

        cli("daemon", "stop")
        endpoint = home / "runtime" / "endpoint.json"
        for _ in range(200):
            if not endpoint.exists():
                break
            time.sleep(.025)
        assert not endpoint.exists(), "fixture daemon did not stop"
        cli("daemon", "start")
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
        assert git("worktree", "list", "--porcelain").count("worktree ") == 4
        print("MCP workspace actions: scope, local adoption, Git isolation, reversible archive and restart receipts passed")
    finally:
        cli("daemon", "stop")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-mcp-workspaces-") as temp:
        exercise(Path(sys.argv[1]).resolve(), Path(temp))
