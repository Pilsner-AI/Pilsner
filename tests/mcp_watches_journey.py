#!/usr/bin/env python3
"""Qualify repository-bound MCP watches through the real local host."""
import json
import os
from datetime import datetime, timedelta, timezone
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost


URL = "https://github.com/fixture/watch/pull/7"
SUB = "subscribe_change_request"
UNSUB = "unsubscribe_change_request"
SHA = "a" * 40
FORGE = """
import json, os, sys
from pathlib import Path
from urllib.parse import parse_qs
scenario = json.loads(Path(os.environ["WATCH_SCENARIO"]).read_text())
args = sys.argv[1:]
with Path(os.environ["WATCH_CALLS"]).open("a") as log:
    log.write(json.dumps(args) + "\\n")
if scenario["offline"]:
    sys.exit(1)
if args[:3] == ["pr", "view", "7"]:
    assert args[3:5] == ["--repo", "github.com/Fixture/Watch"]
    result = {
        "number": 7,
        "state": scenario["state"],
        "url": "https://github.com/Fixture/Watch/pull/7",
        "headRefOid": "a" * 40,
        "title": "Fixture watch",
        "headRefName": "topic",
        "baseRefName": "main",
        "reviewDecision": scenario["decision"],
        "statusCheckRollup": scenario.get("checks") or [
            {"name": scenario.get("check_name", "build"), "conclusion": scenario["check"]},
        ],
    }
else:
    assert args[:5] == ["api", "--hostname", "github.com", "--method", "GET"]
    endpoint, query = args[5].split("?")
    query = parse_qs(query)
    assert query["per_page"] == ["100"] and args[6:] == ["-i"]
    page = query["page"][0]
    source = {
        "repos/Fixture/Watch/issues/7/comments": "comments",
        "repos/Fixture/Watch/pulls/7/comments": "inline",
        "repos/Fixture/Watch/pulls/7/reviews": "reviews",
    }[endpoint]
    pages = scenario.get("activity_pages", {}).get(source)
    if pages is None:
        # Older tools may emit only JSON; full body pages still need a probe.
        assert page == "1"
        result = scenario[source]
    else:
        result = pages[page]
        if result is None:
            sys.exit(1)
        if str(int(page) + 1) in pages:
            print("HTTP/2.0 200 OK")
            # The remote link can describe pagination but cannot select a target.
            print('Link: <https://foreign.invalid/never-request>; rel="next"')
            print()
print(json.dumps(result))
"""


def eventually(predicate, seconds=70):
    limit = time.monotonic() + seconds
    while time.monotonic() < limit:
        result = predicate()
        if result:
            return result
        time.sleep(0.25)
    raise AssertionError("condition did not become true")


def exercise(binary, root):
    home, cwd, other = (root / x for x in ("home", "checkout", "other"))
    home.mkdir(mode=0o700)
    cwd.mkdir()
    other.mkdir()
    state = root / "forge-state.json"
    calls = root / "forge-calls"
    tool = root / "gh"
    tool.write_text(f"#!{sys.executable}\n" + FORGE)
    tool.chmod(0o700)
    config = home / "config.json"
    provider = Path(__file__).resolve().parents[1] / "crates/providers/tests/provider_fixture.py"
    config.write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"codex": {"command": sys.executable, "args": [str(provider), "codex"]}},
        "forge": {
            "git": "/usr/bin/git", "gh": str(tool), "allowNetwork": True,
            "env": {"WATCH_SCENARIO": str(state), "WATCH_CALLS": str(calls), "HOME": str(root)},
        },
    }))
    env = {
        "PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
    }
    for command in (
        ("init", "--quiet", str(cwd)),
        ("-C", str(cwd), "remote", "add", "origin", "git@github.com:Fixture/Watch.git"),
    ):
        subprocess.run(["/usr/bin/git", *command], env=env, check=True, timeout=10)
    scenario = {
        "offline": False, "state": "OPEN", "check": "PENDING", "decision": "",
        "comments": [{"id": 1, "created_at": "2025-01-01T00:00:00Z", "body": "old comment"}],
        "inline": [], "reviews": [],
    }

    def change(**values):
        scenario.update(values)
        replacement = state.with_suffix(".tmp")
        replacement.write_text(json.dumps(scenario))
        replacement.replace(state)

    change()

    def run(path, *args, input_text=None, fail=False):
        result = subprocess.run(
            [path, "--home", home, *args], input=input_text, env=env,
            capture_output=True, text=True, timeout=30,
        )
        if fail:
            assert result.returncode != 0, (args, result.stdout)
            return result.stderr
        assert result.returncode == 0, (args, result.stderr)
        return result.stdout

    def cli(*args, fail=False):
        output = run(binary, "--json", *args, fail=fail)
        return output if fail else json.loads(output)

    def rpc(method, params, workspace=None, agent=None):
        argv = ["--cli", binary]
        if workspace:
            argv.extend(["--workspace-id", workspace])
        if agent:
            argv.extend(["--agent-id", agent])
        messages = [
            {"id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": {"name": "forge-watches-fixture", "version": "1"},
            }},
            {"id": 2, "method": method, "params": params},
        ]
        stdout = run(binary.with_name("pilsner-mcp"), *argv, input_text="".join(
            json.dumps({"jsonrpc": "2.0", **message}) + "\n" for message in messages
        ))
        responses = [json.loads(line) for line in stdout.splitlines()]
        assert [reply["id"] for reply in responses] == [1, 2], responses
        return responses[-1]

    def call(name, url=URL, *, workspace=None, agent=None, fail=False, **extra):
        result = rpc("tools/call", {"name": name, "arguments": {"url": url, **extra}}, workspace, agent)
        if fail:
            assert result.get("error") or result.get("result", {}).get("isError"), result
            return
        assert not result.get("error") and not result["result"]["isError"], result
        return result["result"]["structuredContent"]

    watch_file = home / "data/change-request-watches.json"

    def watches():
        return json.loads(watch_file.read_text()) if watch_file.exists() else []

    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
        workspace = cli("workspace", "create", cwd)["id"]
        outside = cli("workspace", "create", other)["id"]
        create = lambda: cli("rpc", "agent.create", json.dumps({
            "workspaceId": workspace, "provider": "codex", "model": "fixture/base",
        }))["id"]
        agent, peer = create(), create()
        context = {"workspace": workspace, "agent": agent}

        def messages(recipient):
            return [row["data"]["text"] for row in cli("logs", recipient)
                    if row["kind"] == "user_message"
                    and row["data"].get("text", "").startswith("Pilsner change request update")]

        top = {t["name"] for t in rpc("tools/list", {})["result"]["tools"]}
        scoped = {t["name"] for t in rpc("tools/list", {}, **context)["result"]["tools"]}
        assert {SUB, UNSUB}.isdisjoint(top) and {SUB, UNSUB} <= scoped
        for bad_scope in ({}, {"agent": agent}, {"workspace": outside, "agent": agent},
                          {"workspace": workspace, "agent": agent[:16]}):
            call(SUB, fail=True, **bad_scope)
        for bad_url in ("https://foreign.invalid/fixture/watch/pull/7",
                        "https://github.com/other/watch/pull/7",
                        "https://github.com@foreign.invalid/fixture/watch/pull/7",
                        "https://github.com/other/../fixture/watch/pull/7"):
            call(SUB, bad_url, fail=True, **context)
        call(SUB, fail=True, **context, agentId=peer)
        assert not calls.exists()

        initial = call(SUB, " https://GitHub.com./Fixture/Watch/pull/007/?tab=x#comment ", **context)
        assert initial == {
            "url": URL, "state": "open", "headSha": SHA, "checksState": "pending",
            "reviewDecision": None, "stale": False, "subscribed": True,
            "checks": [{"id": '[null,"build",1]', "name": "build", "state": "pending"}],
        }, initial
        assert call(SUB, **context) == initial
        assert len(watches()) == 1
        assert call(UNSUB, workspace=workspace, agent=peer) == {"url": URL, "removed": False}
        change(offline=True)
        assert call(SUB, **context) == {**initial, "stale": True}
        change(offline=False)
        old = "2025-01-01T00:00:00Z"
        now = (datetime.now(timezone.utc) + timedelta(seconds=1)).isoformat()
        first_page = [{"id": i, "submitted_at": old, "state": "COMMENTED"} for i in range(100, 200)]
        approval = {"id": 2, "submitted_at": now, "state": "APPROVED"}
        change(check="SUCCESS", activity_pages={"reviews": {"1": first_page, "2": None}})
        assert call(SUB, **context) == {**initial, "stale": True}
        change(activity_pages={"reviews": {str(i): first_page for i in range(1, 5)}})
        assert call(SUB, **context) == {**initial, "stale": True}
        assert not any("page=4" in arg for line in calls.read_text().splitlines()
                       for arg in json.loads(line))
        change(activity_pages={}, checks=[{"name": f"check-{i}", "conclusion": "SUCCESS"}
                                          for i in range(100)])
        assert call(SUB, **context) == {**initial, "stale": True}
        assert not watches()[0]["notices"]

        change(check="FAILURE", check_name="untrusted check name", checks=None, decision="APPROVED",
               comments=[*scenario["comments"], {"id": 2, "created_at": now, "body": "untrusted fixture text",
                                                 "html_url": f"{URL}#untrusted-activity-fragment"}],
               inline=[{"id": 2, "created_at": now, "html_url": f"{URL}#discussion_r2"}],
               activity_pages={"reviews": {"1": first_page, "2": [first_page[-1], approval]}})
        eventually(lambda: watches()[0]["notices"], seconds=30)
        daemon.restart()
        update = eventually(lambda: messages(agent))[0]
        for fragment in ("Check failed", "Review decision: approved", "New comment",
                         "New inline comment", "New approval"):
            assert fragment in update, update
        for fragment in ("untrusted fixture text", "untrusted check name", "untrusted-activity-fragment"):
            assert fragment not in update, update
        assert f"{URL}#discussion_r2" in update
        assert update.count("New approval") == 1 and len(messages(agent)) == 1
        assert messages(peer) == []

        change(check="SUCCESS")
        eventually(lambda: any("Checks passed" in m for m in messages(agent)))
        assert len(messages(agent)) == 2, messages(agent)

        change(state="CLOSED")
        eventually(lambda: any("Change request closed" in n["text"] for n in watches()[0]["notices"]), seconds=30)
        assert call(UNSUB, **context) == {"url": URL, "removed": True}
        assert call(UNSUB, **context) == {"url": URL, "removed": False}
        daemon.restart()
        closed = call(SUB, **context)
        assert closed["state"] == "closed" and not closed["subscribed"] and not closed["stale"]
        assert watches() == [] and len(messages(agent)) == 2

    print("PASS: agent-scoped forge watch admission, paged activity, stale limits, checks, restart, deduplication and unsubscribe")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-mcp-watches-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
