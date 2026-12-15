#!/usr/bin/env python3
"""Exercise redacted, one-use permits against an isolated synthetic provider."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import uuid

from mcp_fixture import FixtureHost
from mcp_permissions_journey import PRIVATE


LIST_FIELDS = {"id", "agentId", "agentShortId", "name", "description"}
NATIVE = "private-native-permit"


def provider(root):
    agent = os.environ["PILSNER_AGENT_ID"]
    thread, turn = f"{NATIVE}-thread", f"{NATIVE}-turn"
    pending = set()

    def emit(**fields):
        print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

    for line in sys.stdin:
        message = json.loads(line)
        method = message.get("method")
        if method == "initialized":
            continue
        if method == "initialize":
            result = {"userAgent": "pilsner-permit-cli-fixture"}
        elif method in ("thread/start", "thread/resume"):
            result = {"thread": {"id": thread}}
        elif method == "turn/start":
            emit(id=message["id"], result={"turn": {"id": turn}})
            prompt = message["params"]["input"][0]["text"]
            for ordinal in range(3 if prompt == "bulk" else 1):
                callback = f"{NATIVE}-{ordinal}"
                pending.add(callback)
                emit(method="item/commandExecution/requestApproval", id=callback, params={
                    "threadId": thread, "turnId": turn, "itemId": f"{callback}-item",
                    "command": PRIVATE, "cwd": PRIVATE,
                    "proposedExecpolicyAmendment": [PRIVATE],
                })
            continue
        elif method == "turn/interrupt":
            (root / f"{agent}.interrupted").touch()
            emit(id=message["id"], result={})
            emit(method="turn/completed", params={
                "threadId": thread, "turn": {"id": turn, "status": "interrupted"},
            })
            continue
        elif method is None:
            callback = message["id"]
            pending.remove(callback)
            with (root / f"{agent}.jsonl").open("a", encoding="utf-8") as log:
                print(json.dumps({"callback": callback, **message["result"]}), file=log)
            if not pending and message["result"]["decision"] != "cancel":
                emit(method="turn/completed", params={
                    "threadId": thread, "turn": {"id": turn, "status": "completed"},
                })
            continue
        else:
            raise AssertionError(message)
        emit(id=message["id"], result=result)


def exercise(binary, root):
    home, checkout = root / "home", root / "checkout"
    home.mkdir(mode=0o700)
    checkout.mkdir()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {
                "command": sys.executable, "probe": False,
                "args": ["-B", str(Path(__file__).resolve()), "--provider", str(root)],
            },
            **{name: {"disabled": True} for name in ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }), encoding="utf-8")
    env = {
        "PATH": os.defpath,
        "HOME": str(root),
        "TMPDIR": str(root),
        "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
        "TOKIO_WORKER_THREADS": "2",
    }

    def cli(*args, scope=None, fail=False):
        reply = subprocess.run(
            [binary, "--home", home, "--json", *args], cwd=checkout,
            env={**env, **(scope or {})}, capture_output=True, text=True, timeout=45,
        )
        diagnostic = reply.stdout + reply.stderr
        if args[0] == "permit":
            assert PRIVATE not in diagnostic and NATIVE not in diagnostic, diagnostic
        if fail:
            assert reply.returncode != 0, (args, reply.stdout, reply.stderr)
            return diagnostic
        assert reply.returncode == 0, (args, reply.stdout, reply.stderr)
        return json.loads(reply.stdout)

    def permit(*args, **options):
        return cli("permit", *args, **options)

    def stored_id(public_id):
        return public_id if public_id.startswith("agt_") else "agt_" + uuid.UUID(public_id).hex

    def listed(**options):
        rows = permit("ls", **options)
        assert isinstance(rows, list), rows
        assert len({row["id"] for row in rows}) == len(rows), rows
        for row in rows:
            assert set(row) == LIST_FIELDS and row["name"] == "command", row
            assert row["agentShortId"] == row["agentId"][:7], row
            assert isinstance(row["description"], str), row
            uuid.UUID(row["id"])
        return {row["id"]: row for row in rows}

    def wait_for(read, accepted):
        deadline = time.monotonic() + 35
        while True:
            result = read()
            if accepted(result):
                return result
            if time.monotonic() >= deadline:
                raise AssertionError(f"No matching fixture state: {result!r}")
            time.sleep(.1)

    def recorded(agent):
        path = root / f"{agent}.jsonl"
        if not path.exists():
            return []
        return [json.loads(line) for line in path.read_text().splitlines()]

    def assert_decisions(rows, expected, result):
        assert isinstance(rows, list) and len(rows) == len(expected), rows
        by_id = {row["requestId"]: row for row in rows}
        assert by_id == {request: {
            "requestId": request,
            "agentId": entry["agentId"],
            "agentShortId": entry["agentShortId"],
            "name": entry["name"],
            "result": result,
        } for request, entry in expected.items()}, rows

    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
        assert listed() == {}
        workspace = cli("--key", "permit-cli-first", "workspace", "create", checkout)["id"]
        elsewhere = cli("--key", "permit-cli-second", "workspace", "create", checkout)["id"]

        def create(workspace_id, prompt=None, parent=None):
            args = {"workspaceId": workspace_id, "provider": "codex"}
            if prompt is not None:
                args["prompt"] = prompt
            if parent is not None:
                args["parentId"] = parent
            return cli("rpc", "agent.create", json.dumps(args))["id"]

        caller = create(workspace)
        child = create(workspace, "exact", caller)
        bulk = create(workspace, "bulk", child)
        outside = create(elsewhere, "outside", caller)
        scope = {"PILSNER_AGENT_ID": caller, "PILSNER_WORKSPACE_ID": workspace}
        caller_only = {"PILSNER_AGENT_ID": caller}
        outside_only = {"PILSNER_WORKSPACE_ID": elsewhere}
        wrong = {"PILSNER_AGENT_ID": caller, "PILSNER_WORKSPACE_ID": elsewhere}

        pending = wait_for(listed, lambda rows: len(rows) == 5)

        def for_agent(agent):
            return {request: row for request, row in pending.items()
                    if stored_id(row["agentId"]) == agent}

        exact, multiple, external = for_agent(child), for_agent(bulk), for_agent(outside)
        assert (len(exact), len(multiple), len(external)) == (1, 3, 1), pending
        assert listed(scope=scope) == exact | multiple
        assert listed(scope=caller_only) == exact | multiple
        assert listed(scope=outside_only) == external
        permit("ls", scope=wrong, fail=True)
        req = next(iter(exact))
        outside_req = next(iter(external))
        child_ref, bulk_ref, outside_ref = (next(iter(group.values()))["agentId"]
                                            for group in (exact, multiple, external))

        for args in (
            ("allow", child_ref, outside_req),
            ("allow", outside_ref, outside_req),
            ("deny", outside_ref, "--all"),
            ("allow", child_ref, ""),
            ("deny", child_ref, "  "),
            ("allow", "agt_", req),
            ("allow", child_ref, req, "--input", "{}"),
            ("deny", child_ref, req, "--message", "fixture"),
            ("deny", child_ref, outside_req, "--interrupt"),
        ):
            permit(*args, scope=scope, fail=True)
        permit("allow", child_ref, req, scope=wrong, fail=True)
        assert listed() == pending
        assert not any(recorded(agent) for agent in (caller, child, bulk, outside))

        result = permit("allow", child_ref, req, scope=scope)
        assert_decisions(result, exact, "allowed")
        permit("allow", child_ref, req, scope=scope, fail=True)
        for_request = next(iter(multiple))
        prefix = next(for_request[:size] for size in range(12, len(for_request))
                      if sum(key.startswith(for_request[:size]) for key in multiple) == 1)
        result = permit("deny", bulk_ref[:16], prefix, scope=scope)
        assert_decisions(result, {for_request: multiple[for_request]}, "denied")
        permit("deny", bulk_ref, for_request, scope=scope, fail=True)

        remaining = {request: row for request, row in multiple.items() if request != for_request}
        assert listed(scope=scope) == remaining
        assert_decisions(permit("deny", bulk_ref, "--all", scope=scope), remaining, "denied")
        assert listed() == external
        assert_decisions(permit("allow", outside_ref, scope=outside_only), external, "allowed")
        assert listed() == {}
        for agent, count, choice in ((child, 1, "accept"), (bulk, 3, "decline"),
                                     (outside, 1, "accept")):
            replies = wait_for(lambda: recorded(agent), lambda rows: len(rows) == count)
            assert {row["callback"] for row in replies} == {
                f"{NATIVE}-{ordinal}" for ordinal in range(count)
            }, replies
            assert all(row["decision"] == choice for row in replies), replies
            assert cli("wait", agent)["status"] == "idle"
        assert not recorded(caller)

        # A stale request from the preceding turn must not cancel its successor.
        cli("send", child, "next turn")
        current = wait_for(listed, lambda rows: len(rows) == 1)
        stale = {"agentId": child, "requestId": req, "response": {"behavior": "deny", "interrupt": True}}
        cli("rpc", "mcp.permission.respond", json.dumps({"args": stale}), fail=True)
        assert listed() == current
        assert not (root / f"{child}.interrupted").exists()
        cli("send", child, "--active-turn-behavior", "queue", "held after denial")
        result = permit("deny", child_ref, next(iter(current)), "--interrupt", scope=scope)
        assert_decisions(result, current, "denied")
        wait_for(lambda: (root / f"{child}.interrupted").exists(), bool)
        assert recorded(child)[-1]["decision"] == "cancel"
        assert cli("wait", child)["status"] == "idle"
        held = cli("queue", "list", child)
        assert len(held) == 1 and held[0]["held"], held
        assert listed() == {}

        cli("send", bulk, "bulk")
        current = wait_for(listed, lambda rows: len(rows) == 3)
        assert_decisions(permit("deny", bulk_ref, "--all", "--interrupt", scope=scope), current, "denied")
        wait_for(lambda: (root / f"{bulk}.interrupted").exists(), bool)
        assert [row["decision"] for row in recorded(bulk)[-3:]] == ["decline", "decline", "cancel"]
        assert cli("wait", bulk)["status"] == "idle"
        assert listed() == {}
        daemon.restart()
        assert cli("queue", "list", child) == held
        assert listed() == {}
        print("PASS: permit scope, one-use decisions, scoped interrupt, bulk denial and persistent holds")


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--provider":
        assert sys.argv[3] == "app-server"
        provider(Path(sys.argv[2]))
    elif len(sys.argv) == 2 and Path(sys.argv[1]).is_absolute():
        with tempfile.TemporaryDirectory(prefix="pilsner-permit-cli-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
