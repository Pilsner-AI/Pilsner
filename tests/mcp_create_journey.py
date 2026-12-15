#!/usr/bin/env python3
"""Check create_agent through real local MCP stdio and a synthetic Codex peer."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


OWNER_INSTRUCTION = "owner-configured fixture instructions"
CUSTOM_INSTRUCTION = "Custom fixture instruction 71ca\nKeep this journey synthetic."
PRIVATE_MARKERS = (OWNER_INSTRUCTION, CUSTOM_INSTRUCTION.splitlines()[0])

PEER = r"""
import json
import os
from pathlib import Path
import sys

def emit(**frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)

thread = "synthetic-" + os.environ.get("PILSNER_AGENT_ID", "probe")
turn = "synthetic-turn-" + str(os.getpid())
for line in sys.stdin:
    request = json.loads(line)
    method = request["method"]
    if method == "initialized":
        continue
    params = request.get("params", {})
    if method == "initialize":
        result = {"userAgent": "codex/0.159.0"}
    elif method == "model/list":
        result = {"data": [{"id": "vendor/main", "displayName": "Synthetic model",
                             "isDefault": True,
                             "supportedReasoningEfforts": [{"reasoningEffort": "high"}],
                             "serviceTiers": [{"id": "fast", "name": "Fast",
                                               "description": "Synthetic speed"}]}]}
    elif method == "collaborationMode/list":
        result = {"data": [{"mode": "default"}, {"mode": "plan"}]}
    elif method == "config/read":
        result = {"config": {"developer_instructions": os.environ["FIXTURE_OWNER_INSTRUCTION"]}}
    elif method in ("thread/start", "thread/resume"):
        if method == "thread/resume":
            assert params["threadId"] == thread
        result = {"thread": {"id": thread}}
        model = params["model"]
        cwd = params["cwd"]
        launch_method, developer_instructions = method, params.get("developerInstructions")
    elif method == "turn/start":
        assert params["threadId"] == thread
        with Path(os.environ["FIXTURE_JOURNAL"]).open("a") as journal:
            print(json.dumps({
                "agent": os.environ["PILSNER_AGENT_ID"],
                "workspace": os.environ["PILSNER_WORKSPACE_ID"],
                "home": os.environ["PILSNER_HOME"],
                "server": os.environ["PILSNER_AGENT_SERVER_ID"],
                "cwd": cwd, "model": model, "input": params["input"],
                "options": params.get("collaborationMode", {}),
                "tier": params.get("serviceTier"),
                "args": sys.argv[1:], "pid": os.getpid(), "launchMethod": launch_method,
                "developerInstructions": developer_instructions,
            }), file=journal)
        emit(id=request["id"], result={"turn": {"id": turn}})
        emit(method="item/agentMessage/delta", params={
            "threadId": thread, "turnId": turn,
            "delta": "Fixture resumed" if launch_method == "thread/resume" else "Fixture completed",
        })
        emit(method="turn/completed", params={
            "threadId": thread, "turn": {"id": turn, "status": "completed"},
        })
        continue
    else:
        raise AssertionError(method)
    emit(id=request["id"], result=result)
"""


def exercise(binary: Path, root: Path) -> None:
    mcp = binary.with_name("pilsner-mcp")
    home, cwd, new_cwd = (root / name for name in ("home", "workspace", "new workspace"))
    for path in (home, cwd, new_cwd):
        path.mkdir(mode=0o700)
    fixture, journal = root / "peer.py", root / "turns.jsonl"
    fixture.write_text(PEER)
    profile = {
        "adapter": "codex", "command": sys.executable, "args": ["-B", str(fixture)],
        "probe": True,
        "env": {"FIXTURE_JOURNAL": str(journal), "FIXTURE_OWNER_INSTRUCTION": OWNER_INSTRUCTION},
        "models": [{"id": "vendor/main", "label": "Synthetic model", "aliases": ["alias"]}],
        "modes": [
            {"id": "review", "label": "Review", "args": ["synthetic-review"]},
            {"id": "write", "label": "Write", "args": ["synthetic-write"]},
        ],
    }
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True}
               for name in ("codex", "claude", "copilot", "opencode", "pi", "omp")},
            "fixture": profile,
            "disabled-fixture": {**profile, "disabled": True},
            "absent-fixture": {**profile, "command": str(root / "missing-provider")},
            "unsupported-fixture": {**profile, "adapter": "pi", "probe": False},
        },
    }))
    env = {"HOME": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TMPDIR": tempfile.gettempdir(), "GIT_CONFIG_NOSYSTEM": "1",
           "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}

    def assert_no_instruction(text):
        assert all(marker not in text for marker in PRIVATE_MARKERS), "Instruction leaked into output"

    def cli(*args, denied=False, stdin=None):
        reply = subprocess.run([binary, "--home", home, "--json", *args], env=env, input=stdin,
                               capture_output=True, text=True, timeout=65)
        assert_no_instruction(reply.stdout)
        assert_no_instruction(reply.stderr)
        if denied:
            assert reply.returncode != 0, (args, reply.stdout)
            return reply.stderr
        assert reply.returncode == 0, (args, reply.stderr)
        return json.loads(reply.stdout)

    def mcp_requests(calls, *, workspace=None, caller=None, protocol="2025-06-18"):
        requests = [("initialize", {
            "protocolVersion": protocol, "capabilities": {},
            "clientInfo": {"name": "create-fixture", "version": "1"},
        }), *calls]
        data = "".join(json.dumps({
            "jsonrpc": "2.0", "id": i, "method": method, "params": params,
        }) + "\n" for i, (method, params) in enumerate(requests, start=1))
        launch = [mcp, "--home", home, "--cli", binary]
        scoped = env.copy()
        if workspace:
            scoped["PILSNER_WORKSPACE_ID"] = workspace
        if caller:
            scoped["PILSNER_AGENT_ID"] = caller
        process = subprocess.run(launch, input=data, text=True, capture_output=True,
                                 env=scoped, cwd=new_cwd, timeout=30)
        assert_no_instruction(process.stdout)
        assert_no_instruction(process.stderr)
        assert process.returncode == 0, process.stderr
        replies = [json.loads(line) for line in process.stdout.splitlines()]
        assert [reply["id"] for reply in replies] == list(range(1, len(requests) + 1)), replies
        assert replies[0]["result"]["protocolVersion"] == protocol
        return replies[1:]

    def tool_request(name, arguments):
        return ("tools/call", {"name": name, "arguments": arguments})

    def tool(name, arguments, *, denied=False, **context):
        (reply,) = mcp_requests([tool_request(name, arguments)], **context)
        if denied:
            assert "error" in reply or reply.get("result", {}).get("isError"), (arguments, reply)
            return
        output = reply["result"]
        assert not output["isError"], (name, arguments, reply)
        result = json.loads(output["content"][0]["text"])
        if context.get("protocol") == "2024-11-05":
            assert "structuredContent" not in output
        elif name == "start_agent":
            assert output["structuredContent"] == {"result": result}
        else:
            assert result == output["structuredContent"]
        return result

    def turns():
        return [json.loads(line) for line in journal.read_text().splitlines()] if journal.exists() else []

    def assert_instructions(turn):
        text = turn["developerInstructions"]
        assert isinstance(text, str), "Codex did not receive developer instructions"
        assert text.startswith(OWNER_INSTRUCTION + "\n"), "Owner instructions must come first"
        assert text.endswith(CUSTOM_INSTRUCTION), "Custom instructions were changed"

    def finished(agent, message="Fixture completed"):
        result = cli("wait", agent, "--timeout", "8s")
        assert result["status"] == "idle" and result["lastMessage"] == message, result

    with FixtureHost(binary, home, env) as daemon:
        started = daemon.start()
        assert cli("daemon", "status")["pid"] == started["pid"]
        first = cli("workspace", "create", cwd)["id"]
        second = cli("workspace", "create", cwd)["id"]
        archived = cli("workspace", "create", cwd)["id"]
        cli("workspace", "archive", archived)
        (listing,) = mcp_requests([("tools/list", {})])
        tools = {tool["name"]: tool for tool in listing["result"]["tools"]}
        assert "start_agent" in tools
        create = tools["create_agent"]
        assert set(create["inputSchema"]["required"]) == {"title", "provider", "initialPrompt"}
        settings_schema = create["inputSchema"]["properties"]["settings"]
        system_prompt = settings_schema["properties"]["systemPrompt"]
        assert system_prompt["type"] == "string"
        assert system_prompt["minLength"] == 1 and system_prompt["maxLength"] == 32 * 1024
        assert "systemPrompt" not in settings_schema["required"]
        assert not settings_schema["additionalProperties"]
        assert not create["annotations"]["readOnlyHint"]
        assert set(create["outputSchema"]["required"]) == {
            "agentId", "type", "status", "cwd", "currentModeId", "availableModes",
        }

        values = {"title": "  Fixture parent  ", "provider": "fixture/alias",
                  "initialPrompt": "  First synthetic turn\n", "labels": {"topic": "creation"},
                  "background": True, "settings": {
                      "modeId": "review", "thinkingOptionId": "high",
                      "features": {"plan_mode": True, "service_tier": "fast"},
                  }}
        for bad in (
            {"provider": "fixture"}, {"provider": "fixture/"}, {"provider": "unknown/model"},
            {"provider": "disabled-fixture/model"}, {"provider": "absent-fixture/model"},
            {"title": " "}, {"initialPrompt": "\n "}, {"workspaceId": archived},
            {"workspaceId": second}, {"worktreeName": "unsafe"},
            {"parentId": "forged"}, {"labels": {"paseo.parent-agent-id": "forged"}},
            {"labels": {"paseo.parent-server-id": "forged"}},
            {"labels": {"paseo.open-agent-tab.other": "forged"}},
            {"labels": {" PaSeO.other": "forged"}},
            {"settings": {"modeId": "missing"}},
            {"settings": {"thinkingOptionId": "unknown"}},
            {"settings": {"features": {"fake": True}}}, {"notifyOnFinish": True},
        ):
            tool("create_agent", {**values, **bad}, workspace=first, denied=True)
        for invalid in (None, 17, " \t\n", "embedded\0nul", "\u00e9" * (16 * 1024 + 1)):
            tool("create_agent", {**values, "settings": {"systemPrompt": invalid}},
                 workspace=first, denied=True)
        unknown_setting = {"systemPrompt": CUSTOM_INSTRUCTION, "unknown": True}
        tool("create_agent", {**values, "settings": unknown_setting}, workspace=first, denied=True)
        unsupported = {**values, "provider": "unsupported-fixture/vendor/main",
                       "settings": {"systemPrompt": CUSTOM_INSTRUCTION}}
        tool("create_agent", unsupported, workspace=first, denied=True)
        rejected = cli("rpc", "mcp.agent.create", "-", denied=True,
                       stdin=json.dumps({"workspace": first, "args": unsupported}))
        assert "private RPC request failed" in rejected, "Private stdin exposed a daemon diagnostic"
        assert cli("agent", "list") == [] and not turns()
        assert len(cli("workspace", "list")) == 2

        values["idempotencyKey"] = "first-parent"
        values["settings"]["systemPrompt"] = f" \t{CUSTOM_INSTRUCTION}\n "
        parent = tool("create_agent", values, workspace=first)
        assert parent["type"] == "fixture" and parent["workspaceId"] == first
        assert parent["cwd"] == str(cwd) and parent["currentModeId"] == "review"
        assert {mode["id"] for mode in parent["availableModes"]} == {"review", "write"}
        assert "get_agent_status" in parent["guidance"]
        parent_id = parent["agentId"]
        finished(parent_id)
        saved = cli("agent", "inspect", parent_id)
        assert saved["title"] == "Fixture parent" and saved["labels"] == {"topic": "creation"}
        assert saved["background"] and saved["parentId"] is None
        (turn,) = turns()
        assert turn["input"][0]["text"] == "First synthetic turn"
        assert turn["agent"] == parent_id and turn["workspace"] == first and turn["home"] == str(home)
        assert turn["server"] and turn["model"] == "vendor/main" and turn["cwd"] == str(cwd)
        assert turn["args"] == ["synthetic-review", "app-server"]
        assert turn["launchMethod"] == "thread/start"
        assert_instructions(turn)
        assert turn["options"]["mode"] == "plan"
        assert turn["options"]["settings"]["reasoning_effort"] == "high" and turn["tier"] == "fast"

        child = {"title": "Fixture child", "provider": "fixture/vendor/main",
                 "initialPrompt": "Second synthetic turn", "notifyOnFinish": False,
                 "idempotencyKey": "second-child"}
        cli("rpc", "agent.create", json.dumps({"workspaceId": first, "provider": "fixture",
                                              "parentId": parent_id, "prompt": "Must not start"}), denied=True)
        tool("create_agent", {**child, "parentAgentId": parent_id}, workspace=first, denied=True)
        tool("create_agent", {**child, "labels": {"paseo.parent-agent-id": parent_id}},
             workspace=first, denied=True)
        tool("create_agent", child, workspace=first, caller=parent_id[:-4], denied=True)
        tool("create_agent", child, workspace=second, caller=parent_id, denied=True)
        tool("create_agent", {**child, "workspaceId": second}, caller=parent_id, denied=True)
        tool("create_agent", {**child, "settings": {"modeId": "write"}}, caller=parent_id, denied=True)
        tool("create_agent", {**child, "settings": {"features": {"plan_mode": False}}},
             caller=parent_id, denied=True)
        assert len(turns()) == 1
        result = tool("create_agent", child, caller=parent_id)
        assert result["workspaceId"] == first and result["currentModeId"] == "review"
        assert result["parentAgentId"] == parent_id
        child_id = result["agentId"]
        finished(child_id)
        saved = cli("agent", "inspect", child_id)
        assert saved["parentId"] == parent_id and saved["background"] is True
        assert turns()[1]["options"]["mode"] == "plan"

        def wire_snapshot(endpoint, agent):
            token = (home / "runtime/local-credential").read_text().strip()
            with Wire(endpoint["listen"], token, "parent-relation-fixture") as wire:
                assert wire.server_info["features"]["agentDetach"] is True
                wire.send("fetch_agent_request", agentId=agent, requestId="snapshot")
                return wire.receive("fetch_agent_response", "snapshot")["agent"]

        snapshot = wire_snapshot(started, child_id)
        assert snapshot["parentAgentId"] == parent_id
        assert snapshot["labels"]["paseo.parent-agent-id"] == parent_id


        adopted = tool("create_agent", {**child, "workspaceId": second, "background": False},
                       protocol="2024-11-05")
        assert adopted["workspaceId"] == second
        finished(adopted["agentId"])
        detached = tool("create_agent", {**child, "idempotencyKey": "standalone-fixture"})
        assert detached["workspaceId"] not in (first, second) and detached["cwd"] == str(new_cwd)
        finished(detached["agentId"])
        assert not cli("agent", "inspect", detached["agentId"])["background"]

        legacy = tool("start_agent", {"workspaceId": second, "provider": "fixture",
                                      "model": "vendor/main", "prompt": "Legacy fixture"})
        finished(legacy["id"])

        receipt = {"workspace": first, "args": {**child, "initialPrompt": "Keyed fixture"}}
        del receipt["args"]["idempotencyKey"]
        def keyed(request, denied=False):
            return cli("--key", "create-fixture-replay", "rpc", "mcp.agent.create",
                       json.dumps(request), denied=denied)

        keyed_agent = keyed(receipt)["agentId"]
        finished(keyed_agent)
        seen = turns()
        assert len(seen) == 6
        assert all(item["developerInstructions"] is None for item in seen[1:])
        restarted = daemon.restart()
        assert wire_snapshot(restarted, child_id)["parentAgentId"] == parent_id
        token = (home / "runtime/local-credential").read_text().strip()
        with Wire(restarted["listen"], token, "parent-detach-fixture") as wire:
            wire.send("agent.detach.request", agentId=child_id[:-4], requestId="prefix")
            assert wire.receive("agent.detach.response", "prefix")["accepted"] is False
        assert wire_snapshot(restarted, child_id)["parentAgentId"] == parent_id
        original = cli("agent", "inspect", child_id)
        for _ in range(2):
            assert cli("agent", "detach", child_id) == {"agentId": child_id, "status": "detached"}
        assert tool("create_agent", child, caller=parent_id)["agentId"] == child_id
        unparented = cli("agent", "inspect", child_id)
        assert unparented["parentId"] is None
        for field in ("id", "workspaceId", "provider", "status", "sessionId", "archived", "background", "labels"):
            assert original.get(field) == unparented.get(field), (field, original, unparented)
        assert turns() == seen
        restarted = daemon.restart()
        snapshot = wire_snapshot(restarted, child_id)
        assert "parentAgentId" not in snapshot and "paseo.parent-agent-id" not in snapshot["labels"]
        assert keyed(receipt)["agentId"] == keyed_agent
        assert tool("create_agent", values, workspace=first)["agentId"] == parent_id
        tool("create_agent", {**values, "title": "Changed after restart"}, workspace=first, denied=True)
        changed_instructions = {**values["settings"], "systemPrompt": "Changed instructions"}
        tool("create_agent", {**values, "settings": changed_instructions}, workspace=first, denied=True)
        keyed({**receipt, "args": {**child, "initialPrompt": "Conflicting replay"}}, denied=True)
        assert turns() == seen

        cli("agent", "send", parent_id, "Resume after host restart")
        finished(parent_id, "Fixture resumed")
        after = turns()
        assert after[:-1] == seen
        resumed = after[-1]
        assert resumed["agent"] == parent_id and resumed["launchMethod"] == "thread/resume"
        assert resumed["pid"] != turn["pid"] and resumed["input"][0]["text"] == "Resume after host restart"
        assert_instructions(resumed)
        assert parent_id in {row["id"] for row in cli("agent", "list")}
        tool("list_agents", {})

    assert_no_instruction(daemon.log.read_text(encoding="utf-8"))
    print("PASS: create_agent stdio, provider settings, private instructions, scoped denials, and restart")


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 2 or not Path(sys.argv[1]).is_absolute():
        raise SystemExit("usage: python3 -B tests/mcp_create_journey.py /absolute/path/to/pilsner")
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-mcp-create-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
