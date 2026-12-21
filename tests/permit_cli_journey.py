#!/usr/bin/env python3
"""Exercise redacted, one-use permits against an isolated synthetic provider."""

import json
import os
import sqlite3
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import uuid

from mcp_fixture import FixtureHost
from mcp_permissions_journey import PRIVATE
from mcp_voice_journey import Wire


LIST_FIELDS = {"id", "agentId", "agentShortId", "name", "description"}
NATIVE = "private-native-permit"


def provider(root):
    agent = os.environ["PILSNER_AGENT_ID"]
    # A saved session ID is public history. Keep it distinct from callback IDs.
    thread, turn = "fixture-permit-thread", "fixture-permit-turn"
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
                params = {"threadId": thread, "turnId": turn, "itemId": f"{callback}-item"}
                if prompt in ("question", "secret-question"):
                    params["questions"] = [
                        {"id": "native-one", "header": "Topic", "question": "Which topic?",
                         "default": PRIVATE, "metadata": {"credential": PRIVATE}},
                        {"id": "native-two", "header": "Choices", "question": "Pick some colors.",
                         "multiSelect": True, "options": [
                             {"label": "One", "description": PRIVATE, "id": NATIVE},
                             {"label": "Two", "default": PRIVATE},
                         ]},
                    ]
                    if prompt == "secret-question":
                        params["questions"][1].update(isSecret=True, header=PRIVATE, question=PRIVATE)
                    emit(method="item/tool/requestUserInput", id=callback, params=params)
                else:
                    params.update(command=PRIVATE, cwd=PRIVATE, proposedExecpolicyAmendment=[PRIVATE])
                    emit(method="item/commandExecution/requestApproval", id=callback, params=params)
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
            if not pending and message["result"].get("decision") != "cancel":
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
                "command": sys.executable, "probe": False, "models": [{"id": "fixture"}],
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

    def cli(*args, scope=None, fail=False, stdin=None):
        reply = subprocess.run(
            [binary, "--home", home, "--json", *args], cwd=checkout,
            env={**env, **(scope or {})}, input=stdin, capture_output=True, text=True, timeout=45,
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
            assert set(row) == LIST_FIELDS and row["name"] in ("command", "tool"), row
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
        endpoint = daemon.start()
        assert listed() == {}
        workspace = cli("--key", "permit-cli-first", "workspace", "create", checkout)["id"]
        elsewhere = cli("--key", "permit-cli-second", "workspace", "create", checkout)["id"]

        def create(workspace_id, prompt=None, parent=None):
            args = {"workspaceId": workspace_id, "provider": "codex"}
            if prompt is not None:
                args["prompt"] = prompt
            if parent is not None:
                return cli("rpc", "mcp.agent.create", json.dumps({
                    "workspace": workspace_id, "agent": parent,
                    "args": {"provider": "codex/fixture", "initialPrompt": prompt,
                             "title": "Fixture child", "notifyOnFinish": False},
                }))["agentId"]
            return cli("rpc", "agent.create", json.dumps(args))["id"]

        caller = create(workspace)
        child = create(workspace, "exact", caller)
        bulk = create(workspace, "bulk", child)
        outside = create(elsewhere, "outside")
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
            ("deny", child_ref, req, "--message", " "),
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
        token = (home / "runtime/local-credential").read_text()
        with Wire(endpoint["listen"], token, "permit-cli-note") as wire:
            request_id = str(uuid.uuid4())
            wire.send("agent.timeline.set_subscription.request", agentIds=[bulk], requestId=request_id)
            wire.receive("agent.timeline.set_subscription.response", request_id)
            result = permit("deny", bulk_ref[:16], prefix, "--message", "fixture-denial", scope=scope)
            assert_decisions(result, {for_request: multiple[for_request]}, "denied")
            resolved = wire.receive("agent_permission_resolved", for_request, timeout=15)
            assert resolved["resolution"] == {
                "behavior": "deny", "selectedActionId": "deny", "message": "fixture-denial",
            }, resolved
        permit("deny", bulk_ref, for_request, scope=scope, fail=True)

        remaining = {request: row for request, row in multiple.items() if request != for_request}
        assert listed(scope=scope) == remaining
        assert_decisions(permit("deny", bulk_ref, "--all", scope=scope), remaining, "denied")
        assert listed() == external
        # Delay the timeline writer. A delivered decision must disappear from
        # the live list before its caller receives the acknowledgement.
        writer = sqlite3.connect(home / "data/pilsner.db", timeout=15)
        try:
            writer.execute("BEGIN IMMEDIATE")
            assert_decisions(permit("allow", outside_ref, scope=outside_only), external, "allowed")
            assert cli("rpc", "permission.list", json.dumps({"id": outside})) == []
        finally:
            writer.close()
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
        result = permit("deny", child_ref, next(iter(current)), "--interrupt", "--message", "fixture-interrupt", scope=scope)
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
        question = create(workspace, "question", caller)
        waiting = wait_for(listed, lambda rows: len(rows) == 1)
        question_request = next(iter(waiting))
        question_ref = waiting[question_request]["agentId"]
        assert waiting[question_request]["name"] == "tool"
        assert "questions" not in cli("rpc", "permission.list", json.dumps({"id": question}))[0]
        details = permit("inspect", question_ref, question_request, scope=scope)
        assert details == {"agentId": question, "requestId": question_request, "questions": [
            {"header": "Topic", "question": "Which topic?", "choices": [], "multiple": False},
            {"header": "Choices", "question": "Pick some colors.", "choices": ["One", "Two"], "multiple": True},
        ]}, details
        assert "native-one" not in json.dumps(details) and "native-two" not in json.dumps(details)
        permit("inspect", question_ref, question_request, scope=wrong, fail=True)
        permit("inspect", question_ref, outside_req, scope=scope, fail=True)
        edit = json.dumps({"answers": {"Topic": "Synthetic topic", "Choices": "One, Two"}})
        for options in (
            (),
            ("--input", "[]"),
            ("--input", "{}"),
            ("--input", json.dumps({"answers": {"Topic": "missing other answer"}})),
            ("--input", json.dumps({"answers": {"Topic": "Value", "Choices": 5}})),
            ("--input", json.dumps({"answers": {"Topic": "Value", "Choices": "One, "}})),
            ("--input", json.dumps({"answers": {"Topic": "Value", "Other": "Bad"}})),
        ):
            permit("allow", question_ref, question_request, *options, scope=scope, fail=True)
            assert listed() == waiting and not recorded(question)
        permit("allow", question_ref, "--all", "--input", edit, scope=scope, fail=True)
        rpc_args = {"agentId": question, "requestId": question_request}
        for response in (
            {"behavior": "allow", "message": "not a denial"},
            {"behavior": "allow", "updatedInput": None},
            {"behavior": "allow", "updatedPermissions": ["write"]},
            {"behavior": "deny", "message": ""},
        ):
            cli("rpc", "mcp.permission.respond", json.dumps({"args": {**rpc_args, "response": response}}), fail=True)
            assert listed() == waiting and not recorded(question)
        for invalid in ("{\"" + PRIVATE, " " * (32 * 1024 + 1)):
            permit("allow", question_ref, question_request, "--input", "-", stdin=invalid, scope=scope, fail=True)
            assert listed() == waiting and not recorded(question)
        granted = permit("allow", question_ref, question_request, "--input", "-", stdin=edit, scope=scope)
        assert_decisions(granted, waiting, "allowed")
        assert "Synthetic topic" not in json.dumps(granted)
        replied = wait_for(lambda: recorded(question), lambda rows: len(rows) == 1)
        assert replied == [{"callback": f"{NATIVE}-0", "answers": {
            "native-one": {"answers": ["Synthetic topic"]},
            "native-two": {"answers": ["One", "Two"]},
        }}], replied
        assert listed() == {}
        permit("inspect", question_ref, question_request, scope=scope, fail=True)

        secret = create(workspace, "secret-question", caller)
        waiting = wait_for(listed, lambda rows: len(rows) == 1)
        secret_request = next(iter(waiting))
        secret_ref = waiting[secret_request]["agentId"]
        protected = permit("inspect", secret_ref, secret_request, scope=scope, fail=True)
        assert "protected provider questions" in protected and "Which topic?" not in protected
        permit("allow", secret_ref, secret_request, "--input", "-", stdin=edit, scope=scope, fail=True)
        cli("rpc", "mcp.permission.respond", json.dumps({"args": {
            "agentId": secret, "requestId": secret_request,
            "response":{"behavior":"allow","updatedInput":{"answers":{"Topic":"X","Choices":"Y"}}},
        }}), fail=True)
        assert listed() == waiting and not recorded(secret)
        assert_decisions(permit("deny", secret_ref, secret_request, scope=scope), waiting, "denied")
        replies = wait_for(lambda: recorded(secret), lambda rows: len(rows) == 1)
        assert replies == [{"callback": f"{NATIVE}-0", "answers": {}}], replies

        old = root / "synthetic-legacy-ssh"
        old.write_text(f"#!{sys.executable}\n" + """
import json, os, sys
payload = json.dumps({"type":"pilsner.ssh.ready","version":1,"serverInfo":{
    "status":"server_info","serverId":"legacy","features":{},
}}).encode()
sys.stdout.buffer.write(len(payload).to_bytes(4, "big") + payload)
sys.stdout.buffer.flush()
if sys.stdin.buffer.read(4):
    open(os.environ["LEGACY_SEEN"], "w").close()
""")
        old.chmod(0o700)
        seen = root / "legacy-received-request"
        for cmd in (("allow", "--input", edit), ("deny", "--message", "fixture-denial"), ("inspect",)):
            message = cli("--host", "ssh://legacy-permit-fixture", "permit", cmd[0], question_ref,
                          question_request, *cmd[1:], scope={
                              "PILSNER_SSH_EXECUTABLE": str(old), "LEGACY_SEEN": str(seen),
                          }, fail=True)
            assert "Update the host" in message and not seen.exists(), message

        daemon.restart()
        assert cli("queue", "list", child) == held
        assert listed() == {}
        print("PASS: permit scope, safe question inspection and stdin, protected refusal, denial notes and interrupt")


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--provider":
        assert sys.argv[3] == "app-server"
        provider(Path(sys.argv[2]))
    elif len(sys.argv) == 2 and Path(sys.argv[1]).is_absolute():
        with tempfile.TemporaryDirectory(prefix="pilsner-permit-cli-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
