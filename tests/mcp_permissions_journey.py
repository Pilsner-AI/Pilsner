#!/usr/bin/env python3
"""Exercise live, one-use provider decisions through local MCP stdio."""

from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import uuid

from mcp_fixture import FixtureHost


PRIVATE = "/fixture/private/permission-payload"


def provider(root):
    agent = os.environ["PILSNER_AGENT_ID"]
    thread, turn = "private-native-thread", "private-native-turn"
    callback = "private-native-callback"

    def emit(**fields):
        print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

    for line in sys.stdin:
        message = json.loads(line)
        method = message.get("method")
        if method == "initialized":
            continue
        if method == "initialize":
            result = {"userAgent": "pilsner-mcp-permissions-fixture"}
        elif method in ("thread/start", "thread/resume"):
            result = {"thread": {"id": thread}}
        elif method == "turn/start":
            emit(id=message["id"], result={"turn": {"id": turn}})
            emit(method="item/commandExecution/requestApproval", id=callback, params={
                "threadId": thread, "turnId": turn, "itemId": "private-native-item",
                "command": PRIVATE, "cwd": PRIVATE,
                "proposedExecpolicyAmendment": [PRIVATE],
            })
            continue
        elif method == "turn/interrupt":
            emit(id=message["id"], result={})
            emit(method="turn/completed", params={
                "threadId": thread, "turn": {"id": turn, "status": "interrupted"},
            })
            continue
        elif method is None and message["id"] == callback:
            with (root / f"{agent}.jsonl").open("a", encoding="utf-8") as log:
                print(json.dumps(message["result"]), file=log)
            emit(method="turn/completed", params={
                "threadId": thread, "turn": {"id": turn, "status": "completed"},
            })
            continue
        else:
            raise AssertionError(message)
        emit(id=message["id"], result=result)


def exercise(binary, root):
    mcp = binary.with_name("pilsner-mcp")
    assert mcp.is_file(), "Build the MCP companion alongside the CLI"
    home, cwd = root / "home", root / "workspace"
    home.mkdir(mode=0o700)
    cwd.mkdir()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": sys.executable, "probe": False, "models": [{"id": "fixture"}],
                      "args": ["-B", str(Path(__file__).resolve()), "--provider", str(root)]},
            **{name: {"disabled": True} for name in
               ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }), encoding="utf-8")
    env = {
        "PATH": os.defpath, "HOME": str(root), "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
        "TOKIO_WORKER_THREADS": "2",
    }
    log = home / "fixture.log"

    def until(read):
        deadline = time.monotonic() + 25
        while time.monotonic() < deadline:
            if result := read():
                return result
            time.sleep(0.05)
        raise AssertionError(log.read_text())

    def cli(*args):
        reply = subprocess.run([binary, "--home", home, "--json", *args], env=env,
                               text=True, capture_output=True, timeout=45)
        assert reply.returncode == 0, (args, reply.stderr, log.read_text())
        return json.loads(reply.stdout)

    def rpc(method, **args):
        return cli("rpc", method, json.dumps(args))

    def mcp_rpc(method, params, *, caller=None, workspace=None, version="2025-06-18"):
        requests = [
            {"id": 1, "method": "initialize", "params": {
                "protocolVersion": version, "capabilities": {},
                "clientInfo": {"name": "permissions-fixture", "version": "1"},
            }},
            {"id": 2, "method": method, "params": params},
        ]
        batch = "".join(json.dumps({"jsonrpc": "2.0", **req}) + "\n" for req in requests)
        launch = [mcp, "--home", home, "--cli", binary]
        if workspace:
            launch += ["--workspace-id", workspace]
        environment = {**env, "PILSNER_AGENT_ID": caller} if caller else env
        reply = subprocess.run(launch, env=environment, input=batch, text=True,
                               capture_output=True, timeout=25)
        assert reply.returncode == 0, reply.stderr
        responses = [json.loads(line) for line in reply.stdout.splitlines()]
        assert [response["id"] for response in responses] == [1, 2], responses
        assert responses[0]["result"]["protocolVersion"] == version
        return responses[1]

    def call(name, args, **scope):
        return mcp_rpc("tools/call", {"name": name, "arguments": args}, **scope)

    def outcome(reply, version="2025-06-18"):
        assert "error" not in reply, reply
        result = reply["result"]
        assert not result["isError"], reply
        if version < "2025-06-18":
            assert "structuredContent" not in result, reply
            return json.loads(result["content"][0]["text"])
        return result["structuredContent"]

    def listed(**scope):
        version = scope.get("version", "2025-06-18")
        reply = call("list_pending_permissions", {}, **scope)
        assert PRIVATE not in json.dumps(reply), reply
        assert "private-native-" not in json.dumps(reply), reply
        return {item["agentId"]: item for item in outcome(reply, version)["permissions"]}

    def answer(agent, request, response, **scope):
        return call("respond_to_permission", {"agentId": agent, "requestId": request,
                                               "response": response}, **scope)

    def rejected(reply):
        assert reply.get("error") or reply["result"]["isError"], reply

    def create(workspace, parent=None):
        fields = {"workspaceId": workspace, "provider": "codex", "prompt": "fixture decision"}
        if parent:
            return rpc("mcp.agent.create", workspace=workspace, agent=parent, args={
                "provider": "codex/fixture", "initialPrompt": fields["prompt"], "title": "Fixture child",
                "notifyOnFinish": False,
            })["agentId"]
        return rpc("agent.create", **fields)["id"]

    def decision(agent):
        path = root / f"{agent}.jsonl"
        return [json.loads(line)["decision"] for line in path.read_text().splitlines()] if path.exists() else []

    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
        tools = {item["name"]: item for item in mcp_rpc("tools/list", {})["result"]["tools"]}
        assert tools["list_pending_permissions"]["inputSchema"]["additionalProperties"] is False
        assert tools["respond_to_permission"]["inputSchema"]["required"] == [
            "agentId", "requestId", "response",
        ]
        assert listed() == {}
        first = cli("--key", "permission-first", "workspace", "create", cwd)["id"]
        second = cli("--key", "permission-second", "workspace", "create", cwd)["id"]
        ancestor = create(first)
        caller = create(first, ancestor)
        sibling = create(first, ancestor)
        child = create(first, caller)
        grandchild = create(first, child)
        cross = create(second)
        crossed_back = create(first)
        agents = {ancestor, caller, sibling, child, grandchild, cross, crossed_back}

        def full_list():
            values = listed()
            return values if values.keys() == agents else None

        all_pending = until(full_list)
        scope = {"caller": caller, "workspace": first}
        assert listed(**scope).keys() == {child, grandchild}
        assert listed(caller=caller, version="2025-03-26").keys() == {child, grandchild}
        assert listed(workspace=second).keys() == {cross}
        assert listed(caller=sibling) == {}
        rejected(call("list_pending_permissions", {}, caller=caller[:16]))
        rejected(call("list_pending_permissions", {}, caller=caller, workspace=second))
        rejected(call("list_pending_permissions", {"agentId": child}, **scope))

        ids = {agent: item["request"]["id"] for agent, item in all_pending.items()}
        assert len(set(ids.values())) == len(agents)
        for item in all_pending.values():
            request = item["request"]
            assert set(request) == {"id", "provider", "kind", "name", "title", "actions"}
            assert item["status"] == "running", item
            assert request["provider"] == "codex"
            assert request["kind"] == "tool" and request["name"] == "command"
            assert [action["id"] for action in request["actions"]] == ["allow_once", "deny", "cancel"]
            uuid.UUID(request["id"])
        native = rpc("permission.list", id=child)
        assert native[0]["id"] == ids[child] and native[0]["detail"] == PRIVATE, native

        allow = {"behavior": "allow", "selectedActionId": "allow_once"}
        for outside in (ancestor, caller, sibling, cross, crossed_back):
            rejected(answer(outside, ids[outside], allow, **scope))
        rejected(answer(child, ids[grandchild], allow, **scope))
        rejected(answer(child, str(uuid.uuid4()), allow, **scope))
        rejected(answer(child, ids[child], allow, workspace=second))
        rejected(answer("agt_", ids[child], allow, **scope))
        rejected(answer(child, ids[child], {**allow, "updatedInput": {}}, **scope))
        rejected(answer(child, ids[child], {**allow, "updatedPermissions": []}, **scope))
        rejected(answer(child, ids[child], {**allow, "selectedActionId": None}, **scope))
        rejected(answer(child, ids[child], {**allow, "selectedActionId": "allow_always"}, **scope))
        assert listed(**scope).keys() == {child, grandchild}

        def attempt():
            return answer(child[:16].upper(), ids[child], allow, **scope)

        with ThreadPoolExecutor(max_workers=2) as pool:
            replies = list(pool.map(lambda _: attempt(), range(2)))
        accepted = [reply for reply in replies if reply.get("result", {}).get("isError") is False]
        assert len(accepted) == 1 and outcome(accepted[0]) == {"success": True}, replies
        rejected(attempt())
        assert outcome(answer(grandchild, ids[grandchild], {"behavior": "deny", "message": "fixture"},
                              **scope)) == {"success": True}
        # This provider immediately *completes* when the native cancel reply
        # arrives, before a second control operation can reach its pipe.
        rpc("agent.send", id=cross, prompt="left on hold", activeTurnBehavior="queue")
        assert outcome(answer(cross, ids[cross], {"behavior": "deny", "interrupt": True},
                              workspace=second)) == {"success": True}
        assert until(lambda: decision(child)) == ["accept"]
        assert until(lambda: decision(grandchild)) == ["decline"]
        assert until(lambda: decision(cross)) == ["cancel"]
        rows = rpc("queue.list", id=cross)
        assert len(rows) == 1 and rows[0]["held"], rows
        assert not any(decision(agent) for agent in (ancestor, caller, sibling, crossed_back))
        until(lambda: listed(**scope) == {})
        daemon.restart()
        assert rpc("queue.list", id=cross) == rows
        assert listed() == {}
        rejected(answer(ancestor, ids[ancestor], allow))


if __name__ == "__main__":
    if sys.argv[1] == "--provider":
        assert sys.argv[3:] == ["app-server"]
        provider(Path(sys.argv[2]))
    else:
        with tempfile.TemporaryDirectory(prefix="pilsner-mcp-permissions-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
        print("PASS MCP permissions: descendant and workspace scope, redaction, native decisions, race and replay")
