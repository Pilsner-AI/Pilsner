#!/usr/bin/env python3
"""Exercise exact local owner grants using the bundled MCP and synthetic Codex."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import uuid

from mcp_fixture import FixtureHost

SCRIPT = Path(__file__).resolve()
TOKEN = "PILSNER_CHILD_DELEGATION_TOKEN"


def invoke(server, arguments, *, name="create_agent"):
    rows = [
        {"id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "delegation-fixture", "version": "1"},
        }},
        {"id": 2, "method": "tools/call", "params": {
            "name": name, "arguments": arguments,
        }},
    ]
    output = subprocess.run(
        [server["command"], *server["args"]], env={**os.environ, **server["env"]},
        input="".join(json.dumps({"jsonrpc": "2.0", **row}) + "\n" for row in rows),
        text=True, capture_output=True, check=True, timeout=25,
    )
    return json.loads(output.stdout.splitlines()[-1])["result"]


def provider(root):
    assert TOKEN not in os.environ
    agent = os.environ["PILSNER_AGENT_ID"]
    thread, turn = f"thread-{uuid.uuid4()}", f"turn-{os.getpid()}"
    server = None

    def emit(**value):
        print(json.dumps({"jsonrpc": "2.0", **value}), flush=True)

    def finish(status):
        emit(method="turn/completed", params={
            "threadId": thread, "turn": {"id": turn, "status": status},
        })

    for line in sys.stdin:
        message = json.loads(line)
        method, params = message["method"], message.get("params", {})
        if method == "initialized":
            continue
        response = {}
        if method == "initialize":
            response = {"userAgent": "codex/0.159.0"}
        elif method in ("thread/start", "thread/resume"):
            servers = params.get("config", {}).get("mcp_servers", {})
            server = servers.get("pilsner")
            assert all(TOKEN not in cfg.get("env", {}) for name, cfg in servers.items() if name != "pilsner")
            thread = params.get("threadId", thread)
            response = {"thread": {"id": thread}}
        elif method == "turn/start":
            prompt = params["input"][0]["text"]
            emit(id=message["id"], result={"turn": {"id": turn}})
            with (root / f"{agent}.jsonl").open("a") as journal:
                print(json.dumps(prompt), file=journal)
            if prompt.startswith("delegate "):
                assert server is not None
                if TOKEN in server["env"]:
                    # Emit a synthetic provider echo to verify native redaction.
                    emit(method="item/agentMessage/delta", params={
                        "threadId": thread, "turnId": turn,
                        "delta": "credential:" + server["env"][TOKEN],
                    })
                command = json.loads(prompt.removeprefix("delegate "))
                for name, target in command["targets"].items():
                    result = invoke(server, {
                        "workspaceId": target, "title": name, "provider": "codex/fixture",
                        "initialPrompt": command["childPrompt"], "idempotencyKey": name,
                    })
                    (root / f"{name}.json").write_text(json.dumps(result))
            if prompt.startswith("capture "):
                name = prompt.removeprefix("capture ")
                assert server is not None and TOKEN in server["env"]
                with (root / f"{name}.private").open("x") as capture:
                    os.fchmod(capture.fileno(), 0o600)
                    json.dump(server, capture)
                wait_for(lambda: (root / f"release-{name}").exists(), "launch capture was not released")
                if name == "failed-launch":
                    sys.exit(13)
            if prompt.startswith("gate "):
                name = prompt.removeprefix("gate ")
                wait_for(lambda: (root / f"release-{name}").exists(), "turn gate was not released")
            if prompt.startswith("Agent completion notice:") or "require-unprivileged-turn" in prompt:
                assert server is not None and TOKEN not in server["env"]
            if not prompt.startswith("hold"):
                finish("completed")
            continue
        elif method == "turn/interrupt":
            emit(id=message["id"], result={})
            finish("interrupted")
            continue
        else:
            raise AssertionError(method)
        emit(id=message["id"], result=response)


def wait_for(check, label):
    deadline = time.monotonic() + 35
    while time.monotonic() < deadline:
        if result := check():
            return result
        time.sleep(0.06)
    raise AssertionError(label)


def exercise(binary, root):
    home = root / "home"
    home.mkdir(mode=0o700)
    directories = [root / name for name in ("source", "target", "other")]
    for path in directories:
        path.mkdir()
    config_path = home / "config.json"
    config = {
        "listen": "127.0.0.1:0", "tools": {"enabled": True},
        "providers": {
            "codex": {"command": sys.executable, "probe": False,
                      "args": ["-B", str(SCRIPT), "--provider", str(root)],
                      "models": [{"id": "fixture"}]},
            **{name: {"disabled": True} for name in ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }
    config_path.write_text(json.dumps(config))
    env = {
        "HOME": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
        "TMPDIR": tempfile.gettempdir(), "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2",
        TOKEN: "ambient-synthetic-value",
    }

    def cli(*args, accepted=True):
        out = subprocess.run([binary, "--home", home, "--json", *args], env=env,
                             text=True, capture_output=True, timeout=25)
        if accepted:
            assert out.returncode == 0, (args[0], out.stderr)
            return json.loads(out.stdout)
        assert out.returncode != 0, args[0]
        return None

    def rpc(method, accepted=True, **kwargs):
        return cli("rpc", method, json.dumps(kwargs), accepted=accepted)

    def result(name):
        path = root / f"{name}.json"
        return wait_for(lambda: json.loads(path.read_text()) if path.exists() and path.stat().st_size else None,
                        f"no MCP result for {name}")

    def prompts(agent):
        path = root / f"{agent}.jsonl"
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def idle(agent):
        try:
            return wait_for(lambda: rpc("agent.get", id=agent)["status"] == "idle", "agent not idle")
        except AssertionError as error:
            error.add_note(f"agent: {rpc('agent.get', id=agent)}")
            error.add_note(f"logs: {rpc('agent.logs', id=agent)}")
            error.add_note(f"host: {(home / 'fixture.log').read_text()}")
            raise

    with FixtureHost(binary, home, env) as host:
        host.start()
        source, target, other = [cli("workspace", "create", cwd)["id"] for cwd in directories]
        parent = rpc(
            "agent.create", workspaceId=source, provider="codex", title="Parent",
            mcpServers={"separate": {"type": "stdio", "command": "/bin/false", "env": {"FIXTURE": "1"}}},
        )["id"]

        def grant(enabled, trusted=None):
            config["trustedWorkspaces"] = [source, target, other] if trusted is None else trusted
            config["childDelegations"] = ([{
                "parentAgentId": parent, "sourceWorkspaceId": source, "targetWorkspaceId": target,
            }] if enabled else [])
            config_path.write_text(json.dumps(config))
            return rpc("reload", details=True)

        def delegate(child_prompt, **targets):
            rpc("agent.send", id=parent, prompt="delegate " + json.dumps({
                "targets": targets, "childPrompt": child_prompt,
            }))
            idle(parent)

        def start_capture(name):
            rpc("agent.send", id=parent, prompt=f"capture {name}")
            path = root / f"{name}.private"
            return wait_for(lambda: json.loads(path.read_text()) if path.exists() and path.stat().st_size else None,
                            "no bundled MCP configuration captured")

        def release(name):
            (root / f"release-{name}").touch()

        delegate("Remote denied", **{"Default-denied": target})
        assert result("Default-denied")["isError"]
        grant(True, [source, other])
        delegate("Untrusted target denied", **{"Untrusted-target": target})
        assert result("Untrusted-target")["isError"]
        assert "trustedWorkspaces" in grant(True)["appliedPaths"]
        request = {"title": "Forged", "provider": "codex/fixture",
                   "initialPrompt": "Never", "workspaceId": target}
        rpc("mcp.agent.create", accepted=False, workspace=source, agent=parent, args=request)
        rpc("mcp.agent.create", accepted=False, workspace=other, agent=parent,
            delegationToken="a" * 64, args=request)
        rpc("mcp.agent.create", accepted=False, workspace=source, agent=parent,
            delegationToken="a" * 64, args=request)

        delegate("successful child", **{"Out-of-scope": other, "Granted-child": target})
        assert result("Out-of-scope")["isError"]
        child = result("Granted-child")["structuredContent"]
        assert child["workspaceId"] == target and child["parentAgentId"] == parent, child
        assert rpc("agent.get", id=child["agentId"])["parentId"] == parent
        notice = f"Agent completion notice: agent {child['agentId']} completed"
        wait_for(lambda: any(p.startswith(notice) for p in prompts(parent)), "missing cross-workspace notice")
        logs = rpc("agent.logs", id=parent)
        assert any(row["data"].get("text") == "credential:[redacted]" for row in logs), logs
        idle(parent)

        sibling = rpc("agent.create", workspaceId=source, provider="codex", title="Sibling")["id"]
        old_server = start_capture("old-launch")
        probe = {
            "workspaceId": target, "provider": "codex/fixture", "title": "Proof control",
            "initialPrompt": "proof control", "notifyOnFinish": False,
        }
        control_child = invoke(old_server, probe)["structuredContent"]["agentId"]
        idle(control_child)
        copied = {**old_server, "env": {**old_server["env"], "PILSNER_AGENT_ID": sibling}}
        assert invoke(copied, {**probe, "title": "Wrong parent"})["isError"]
        release("old-launch")
        idle(parent)
        assert invoke(old_server, {**probe, "title": "Completed launch"})["isError"]
        failed_server = start_capture("failed-launch")
        release("failed-launch")
        wait_for(lambda: rpc("agent.get", id=parent)["status"] == "error", "provider exit was not recorded")
        assert invoke(failed_server, {**probe, "title": "Exited launch"})["isError"]
        active_server = start_capture("changed-launch")
        assert invoke(old_server, {**probe, "title": "New launch, old proof"})["isError"]
        config["tools"]["enabled"] = False
        assert "tools" in grant(True)["appliedPaths"]
        assert invoke(active_server, {**probe, "title": "Disabled issuer"})["isError"]
        config["tools"]["enabled"] = True
        assert "tools" in grant(True)["appliedPaths"]
        assert invoke(active_server, {**probe, "title": "Re-enabled issuer"})["isError"]
        release("changed-launch")
        idle(parent)

        rpc("mcp.agent.send", workspace=source, agent=sibling, args={
            "agentId": parent, "prompt": "require-unprivileged-turn", "notifyOnFinish": False,
        })
        wait_for(lambda: any("require-unprivileged-turn" in p for p in prompts(parent)),
                 "attributed turn did not start")
        idle(parent)

        delegate("hold: wait for revocation", **{"Revoked-child": target})
        revoked = result("Revoked-child")["structuredContent"]["agentId"]
        wait_for(lambda: prompts(revoked), "child did not start")
        grant(False)
        grant(True)  # Re-adding a grant cannot resurrect a notice issued under its old epoch.
        rpc("agent.stop", id=revoked)
        idle(revoked)

        delegate("hold: wait for explicit detach", **{"Detached-child": target})
        detached = result("Detached-child")["structuredContent"]["agentId"]
        wait_for(lambda: prompts(detached), "detached child did not start")
        assert cli("agent", "detach", detached)["status"] == "detached"
        assert rpc("agent.get", id=detached)["parentId"] is None
        rpc("agent.stop", id=detached)
        idle(detached)

        delegate("hold: wait for parent archive", **{"Archived-parent-child": target})
        survivor = result("Archived-parent-child")["structuredContent"]["agentId"]
        wait_for(lambda: prompts(survivor), "child did not start before parent archive")
        assert rpc("agent.archive", id=parent)["archived"] is True
        info = rpc("agent.get", id=survivor)
        assert info["parentId"] is None and not info["archived"], info
        assert rpc("agent.restore", id=parent)["archived"] is False
        rpc("agent.stop", id=survivor)
        idle(survivor)

        assert rpc("workspace.archive", id=target)["archived"] is True
        delegate("No archived target", **{"Archived-target": target})
        assert result("Archived-target")["isError"]
        assert rpc("workspace.restore", id=target)["archived"] is False

        def queued_notice(tag):
            child_gate, parent_gate = f"child-{tag}", f"parent-{tag}"
            title = f"Queued-{tag}"
            delegate(f"gate {child_gate}", **{title: target})
            queued_child = result(title)["structuredContent"]["agentId"]
            wait_for(lambda: f"gate {child_gate}" in prompts(queued_child), "child gate did not start")
            rpc("agent.send", id=parent, prompt=f"gate {parent_gate}")
            wait_for(lambda: f"gate {parent_gate}" in prompts(parent), "parent gate did not start")
            release(child_gate)
            pending = wait_for(lambda: next((
                row for row in rpc("queue.list", id=parent) if queued_child in row["prompt"]
            ), None), "finish notice was not admitted into the busy parent's queue")
            assert not pending["held"]
            return title, child_gate, parent_gate, queued_child, pending["id"]

        def assert_immutable(message):
            rpc("queue.edit", accepted=False, id=parent, messageId=message, prompt="Do not dispatch")
            rpc("queue.promote", accepted=False, id=parent, messageId=message)

        title, child_gate, parent_gate, queued_revoked, message = queued_notice("revocation")
        assert_immutable(message)
        grant(False)
        grant(True)
        release(parent_gate)
        wait_for(lambda: any(row["id"] == message and row["held"] for row in rpc("queue.list", id=parent)),
                 "revoked queued notice was not held")
        assert_immutable(message)
        host.restart()
        assert_immutable(message)
        (root / f"{title}.json").unlink()
        delegate(f"gate {child_gate}", **{title: target})
        assert result(title)["structuredContent"]["agentId"] == queued_revoked
        assert prompts(queued_revoked) == [f"gate {child_gate}"], "receipt recovery repeated the child turn"
        assert [row["id"] for row in rpc("queue.list", id=parent) if queued_revoked in row["prompt"]] == [message]
        rpc("queue.remove", id=parent, messageId=message)

        _, _, parent_gate, queued_archived, message = queued_notice("archive")
        assert rpc("workspace.archive", id=target)["archived"] is True
        release(parent_gate)
        wait_for(lambda: any(row["id"] == message and row["held"] for row in rpc("queue.list", id=parent)),
                 "archived child's queued notice was not held")
        assert rpc("workspace.restore", id=target)["archived"] is False
        assert_immutable(message)
        rpc("queue.remove", id=parent, messageId=message)

        delegate("control child", **{"Control-child": target})
        control = result("Control-child")["structuredContent"]["agentId"]
        wait_for(lambda: any(control in p for p in prompts(parent)), "missing control notice")
        notices = [p for p in prompts(parent) if p.startswith("Agent completion notice:")]
        assert all(agent not in notice for agent in (revoked, detached, survivor, queued_revoked, queued_archived)
                   for notice in notices)
        print("PASS: scoped MCP child creation, private launch proof expiry, revocation and archive before notice dispatch, and receipt recovery")


if __name__ == "__main__":
    if len(sys.argv) > 2 and sys.argv[1] == "--provider":
        provider(Path(sys.argv[2]))
    else:
        with tempfile.TemporaryDirectory(prefix="pilsner-delegation-") as temp:
            exercise(Path(sys.argv[1]).resolve(), Path(temp))
