#!/usr/bin/env python3
"""Exercise schema-bound Codex turns from disposable run fixtures."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost

SCHEMA = {"type": "object", "properties": {"answer": {"type": "integer"}},
          "required": ["answer"], "additionalProperties": False}
LOCAL_REF = {**SCHEMA, "properties": {"answer": {"$ref": "#/$defs/value"}},
             "$defs": {"value": {"type": "integer"}}}
SECRET = "native fixture output must remain private"
RESULT = {"answer": 42}


def provider(root):
    agent = os.environ["PILSNER_AGENT_ID"]
    thread = f"schema-thread-{agent}"
    journal = root / "native.jsonl"
    active = None

    def emit(**frame):
        print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)

    def event(method, **params):
        emit(method=method, params={"threadId": thread, **params})

    for line in sys.stdin:
        request = json.loads(line)
        method = request.get("method")
        params = request.get("params", {})
        if method is None:
            assert request["id"] == 101 and request["result"]["decision"] == "decline"
            event("turn/completed", turn={"id": active, "status": "completed"})
            active = None
            continue
        if method == "initialized":
            continue
        if method == "initialize":
            emit(id=request["id"], result={"userAgent": "codex/0.159.0"})
        elif method in ("thread/start", "thread/resume"):
            if method == "thread/resume":
                assert params["threadId"] == thread
            emit(id=request["id"], result={"thread": {"id": thread}})
        elif method == "turn/start":
            assert params["threadId"] == thread and active is None, request
            prior = sum(json.loads(row)["agent"] == agent for row in
                        journal.read_text().splitlines()) if journal.exists() else 0
            with journal.open("a", encoding="utf-8") as out:
                print(json.dumps({"agent": agent, "schema": params.get("outputSchema")}), file=out)
            active = uuid4().hex
            emit(id=request["id"], result={"turn": {"id": active}})
            event("turn/started", turn={"id": active})
            mode = (root / "behavior").read_text()
            if mode == "hold":
                continue
            if mode == "permission":
                emit(id=101, method="item/commandExecution/requestApproval", params={
                    "threadId": thread, "turnId": active, "itemId": "schema-permission",
                    "command": "echo fixture", "reason": "Synthetic schema permission",
                })
                continue
            if mode == "plain":
                message = "Plain fixture reply"
            elif mode == "invalid" or (mode == "retry" and prior == 0):
                message = json.dumps({"answer": SECRET})
            else:
                assert mode in ("valid", "retry")
                message = json.dumps(RESULT)
            midpoint = len(message) // 2
            for chunk in (message[:midpoint], message[midpoint:]):
                event("item/agentMessage/delta", turnId=active, itemId=f"reply-{active}", delta=chunk)
            event("turn/completed", turn={"id": active, "status": "completed"})
            active = None
        elif method == "turn/interrupt":
            assert active == params["turnId"]
            emit(id=request["id"], result={})
            event("turn/completed", turn={"id": active, "status": "interrupted"})
            active = None
        else:
            raise AssertionError(method)


def exercise(binary, root):
    home, checkout = root / "home", root / "checkout"
    for path in (home, checkout):
        path.mkdir(mode=0o700)
    mode = root / "behavior"
    mode.write_text("valid")
    schema_file = root / "schema fixture.json"
    schema_file.write_text(json.dumps(LOCAL_REF))
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": sys.executable, "probe": False,
                      "args": ["-B", str(Path(__file__).resolve()), "--provider", str(root)]},
            **{name: {"disabled": True}
               for name in ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }), encoding="utf-8")
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}

    def invoke(*args, fail=False):
        reply = subprocess.run([binary, "--home", home, *args], cwd=checkout, env=env,
                               capture_output=True, text=True, timeout=60)
        if fail:
            assert reply.returncode != 0 and not reply.stdout.strip() and reply.stderr, (args, reply)
            return reply.stderr
        assert reply.returncode == 0 and not reply.stderr, (args, reply)
        return json.loads(reply.stdout)

    def raw(*args):
        return invoke("--json", *args)

    def turns():
        journal = root / "native.jsonl"
        if not journal.exists():
            return []
        return [json.loads(row) for row in journal.read_text().splitlines()]

    def check_native(start, count, expected_schema):
        added = turns()[start:]
        assert len(added) == count and all(row["schema"] == expected_schema for row in added), added
        assert len({row["agent"] for row in added}) == 1, added
        return added[0]["agent"]

    def schema_failed(message):
        assert SECRET not in message, message
        error = json.loads(message)["error"]
        assert error["code"] == "OUTPUT_SCHEMA_FAILED", error
        assert error["message"], error

    with FixtureHost(binary, home, env) as host:
        host.start()
        workspace = raw("workspace", "create", checkout)["id"]
        prefix = ("--format", "json", "run", "--workspace", workspace)
        initial = raw("agent", "list")
        inline = json.dumps(SCHEMA)

        for invalid, flags in [
            (inline, ("--no-wait",)),
            ('{"type": ', ()),
            ('{"type":"not-a-json-schema-type"}', ()),
            (json.dumps({"type": "object", "properties": {
                "answer": {"$ref": "https://example.invalid/schema.json"}}}), ()),
        ]:
            invoke(*prefix, "--output-schema", invalid, *flags, "Never start", fail=True)
            assert raw("agent", "list") == initial
            assert not turns()

        assert invoke(*prefix, "--output-schema", inline, "Return the inline result") == RESULT
        first = check_native(0, 1, SCHEMA)
        mode.write_text("plain")
        raw("send", first, "Follow up normally")
        assert raw("wait", first)["lastMessage"] == "Plain fixture reply"
        assert check_native(1, 1, None) == first
        mode.write_text("valid")

        position = len(turns())
        assert invoke(*prefix, "--output-schema", schema_file, "Return the local-reference result") == RESULT
        check_native(position, 1, LOCAL_REF)

        mode.write_text("plain")
        position = len(turns())
        ordinary = invoke(*prefix, "Run without a schema")
        assert ordinary["status"] == "completed" and ordinary["agentId"].startswith("agt_"), ordinary
        check_native(position, 1, None)
        position = len(turns())
        agent = raw("rpc", "agent.create", json.dumps({
            "workspaceId": workspace, "provider": "codex", "prompt": "Internal create without a schema",
        }))["id"]
        assert raw("wait", agent)["status"] == "idle"
        assert check_native(position, 1, None) == agent

        mode.write_text("retry")
        position = len(turns())
        assert invoke(*prefix, "--output-schema", inline, "Retry once") == RESULT
        check_native(position, 2, SCHEMA)

        mode.write_text("invalid")
        position = len(turns())
        schema_failed(invoke(*prefix, "--output-schema", inline, "Always invalid", fail=True))
        check_native(position, 3, SCHEMA)

        mode.write_text("hold")
        position = len(turns())
        schema_failed(invoke(*prefix, "--output-schema", inline, "--wait-timeout", "1s",
                             "Hold the first response", fail=True))
        held = check_native(position, 1, SCHEMA)
        assert raw("rpc", "agent.get", json.dumps({"id": held}))["status"] == "running"
        raw("agent", "stop", held)

        mode.write_text("permission")
        position = len(turns())
        schema_failed(invoke(*prefix, "--output-schema", inline, "Ask for permission", fail=True))
        paused = check_native(position, 1, SCHEMA)
        pending = raw("permission", "list", paused)
        assert len(pending) == 1
        assert raw("permission", "resolve", paused, pending[0]["id"], "deny")["resolved"]
        assert raw("wait", paused)["status"] == "idle"
        assert check_native(position, 1, SCHEMA) == paused

        mode.write_text("valid")
        position = len(turns())
        args = ("--key", "structured-fixture", *prefix, "--output-schema", inline, "Stable response")
        assert invoke(*args) == RESULT
        check_native(position, 1, SCHEMA)
        assert invoke(*args) == RESULT
        host.restart()
        assert invoke(*args) == RESULT
        original = check_native(position, 1, SCHEMA)
        mode.write_text("plain")
        raw("send", original, "An unrelated question")
        assert raw("wait", original)["lastMessage"] == "Plain fixture reply"
        host.restart()
        assert invoke(*args) == RESULT
        assert raw("wait", original)["lastMessage"] == "Plain fixture reply"
        assert check_native(position + 1, 1, None) == original
    print("PASS: schema validation, native request, structured retries, timeout, and durable replay")


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--provider":
        assert sys.argv[3] == "app-server"
        provider(Path(sys.argv[2]))
    elif __debug__ and len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="pilsner-agent-run-schema-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
