#!/usr/bin/env python3
"""Exercise bounded logs and a continuous same-agent stream using a synthetic provider."""
import json
import os
from pathlib import Path
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


PRIVATE = "synthetic-approval-private"
TOOL_PRIVATE = "synthetic-tool-private"
NOTE_PRIVATE = "synthetic-operator-note"


def provider(root):
    agent = os.environ["PILSNER_AGENT_ID"]
    thread = f"thread-{agent}"

    def emit(**fields):
        print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

    pending = None

    def tool(turn, status):
        emit(method="item/started" if status == "inProgress" else "item/completed", params={
            "threadId": thread, "turnId": turn, "item": {
                "type": "commandExecution", "id": f"{TOOL_PRIVATE}-{turn}", "status": status,
                "command": TOOL_PRIVATE, "aggregatedOutput": TOOL_PRIVATE,
            },
        })

    def complete(turn):
        emit(method="turn/completed", params={
            "threadId": thread, "turn": {"id": turn, "status": "completed"},
        })

    for line in sys.stdin:
        request = json.loads(line)
        method = request.get("method")
        if method is None:
            assert pending is not None and request["id"] == PRIVATE
            decision = request["result"]["decision"]
            assert decision == ("decline" if pending == "turn-second approval" else "accept")
            tool(pending, "failed" if decision == "decline" else "completed")
            complete(pending)
            pending = None
            continue
        if method == "initialized":
            continue
        if method == "initialize":
            result = {"userAgent": "logs-fixture"}
        elif method in ("thread/start", "thread/resume"):
            result = {"thread": {"id": thread}}
        elif method == "turn/start":
            prompt = request["params"]["input"][0]["text"]
            turn = f"turn-{prompt}"
            emit(id=request["id"], result={"turn": {"id": turn}})
            if prompt in ("approval", "second approval"):
                tool(turn, "inProgress")
                pending = turn
                emit(method="item/commandExecution/requestApproval", id=PRIVATE, params={
                    "threadId": thread, "turnId": turn, "command": PRIVATE,
                    "itemId": f"{TOOL_PRIVATE}-{turn}", "cwd": PRIVATE,
                })
                continue
            if prompt == "hold":
                (root / "provider-held").touch()
                deadline = time.monotonic() + 20
                while not (root / "provider-release").exists():
                    assert time.monotonic() < deadline
                    time.sleep(0.025)
            for n in range(151 if prompt == "paged" else 1):
                emit(method="item/agentMessage/delta", params={
                    "threadId": thread, "turnId": turn, "itemId": f"item-{prompt}-{n}", "delta": f"Reply to {prompt}",
                })
            complete(turn)
            continue
        else:
            raise AssertionError(method)
        emit(id=request["id"], result=result)


def exercise(binary, root):
    home = root / "home"
    checkout = root / "checkout"
    home.mkdir(mode=0o700)
    checkout.mkdir()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"codex": {"command": sys.executable, "probe": False,
                                "args": ["-B", str(Path(__file__).resolve()), "--provider", str(root)]}},
    }), encoding="utf-8")
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}

    def call(*args, scope=None, fail=False):
        result = subprocess.run([binary, "--home", home, *args], cwd=checkout,
                                env={**env, **(scope or {})}, capture_output=True, text=True, timeout=30)
        if fail:
            assert result.returncode and not result.stdout, (args, result)
            return result.stderr
        assert result.returncode == 0 and not result.stderr, (args, result)
        return result.stdout

    def raw(*args, **kwargs):
        return json.loads(call("--json", *args, **kwargs))

    def view(agent, *args, **kwargs):
        return json.loads(call("-o", "json", "agent", "logs", agent, *args, **kwargs))

    def wait_for(test):
        deadline = time.monotonic() + 18
        while not test():
            assert time.monotonic() < deadline
            time.sleep(0.05)

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        work = raw("workspace", "create", checkout, "--name", "First")["id"]
        other = raw("workspace", "create", checkout, "--name", "Other")["id"]
        assert work != other

        def run(workspace, prompt):
            ident = raw("run", "--workspace", workspace, "--no-wait", prompt)["id"]
            assert raw("wait", ident)["status"] == "idle"
            return ident

        agent = run(work, "first")
        foreign = run(other, "private-foreign")
        original = raw("logs", agent)
        assert all(row["agentId"] == agent for row in original) and len(original) > 2
        assert raw("agent", "logs", agent, "--after", str(original[-2]["seq"])) == original[-1:]
        assert raw("logs", agent[:-6].upper()) == original
        assert "ambiguous" in call("agent", "logs", "agt_", fail=True)
        assert view(agent, "--filter", "permissions")["items"] == []
        assert call("logs", agent, "--filter", "invalid", fail=True)
        assert call("logs", agent, "--after", "1", "--follow", fail=True)
        assert "invalid --since" in call("logs", agent, "--since", "not a timestamp", fail=True)
        assert "Reply to first" in call("agent", "logs", agent)

        scope = {"PILSNER_WORKSPACE_ID": work, "PILSNER_AGENT_SERVER_ID": endpoint["serverId"]}
        assert view("agt_", "--tail", "1", scope=scope) == {
            "agentId": agent, "items": [{"type": "assistant_message", "text": "Reply to first"}],
        }
        assert view(agent, "--filter", "user-message")["items"][0]["text"] == "first"
        assert view(agent, "--filter", "errors")["items"] == []
        assert view(agent, "--tail", "0") == {"agentId": agent, "items": []}
        assert view(agent, "--since", "9999-01-01T00:00:00+01:00")["items"] == []
        assert view(agent, "--since", "2000-01-01T00:00:00Z")["items"]
        assert "not found" in call("logs", foreign, scope=scope, fail=True)
        assert "different host" in call("logs", agent, scope={**scope, "PILSNER_AGENT_SERVER_ID": "bad"}, fail=True)
        paged = run(other, "paged")
        assert len(raw("logs", paged)) > 100
        assert view(paged, "--tail", "1", "--filter", "user-message")["items"][0]["text"] == "paged"

        raw("send", agent, "hold")
        wait_for(lambda: (root / "provider-held").exists())
        out, err = root / "follow.out", root / "follow.err"
        with out.open("w") as stdout, err.open("w") as stderr:
            process = subprocess.Popen(
                [binary, "--home", home, "--json", "agent", "logs", agent[:-6],
                 "--follow", "--tail", "1", "--filter", "text"], cwd=checkout,
                env={**env, **scope}, stdout=stdout, stderr=stderr,
            )
        try:
            wait_for(lambda: '"text":"hold"' in out.read_text())
            (root / "provider-release").touch()
            wait_for(lambda: "Reply to hold" in out.read_text())
            assert raw("wait", agent)["status"] == "idle"
            raw("send", agent, "later turn")
            wait_for(lambda: "Reply to later turn" in out.read_text())
            process.send_signal(signal.SIGINT)
            assert process.wait(timeout=10) == 0, err.read_text()
            items = [json.loads(line) for line in out.read_text().splitlines()]
            assert [item["text"] for item in items] == ["hold", "Reply to hold", "later turn", "Reply to later turn"], items
            assert not err.read_text()
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)
        print("PASS: scoped logs, raw cursor compatibility, filters, bounded history and continuous same-agent follow")

        def permit_pending():
            rows = raw("permit", "ls", scope=scope)
            return rows[0] if rows else None

        def wait_permission():
            wait_for(permit_pending)
            return permit_pending()["id"]

        raw("send", agent, "approval")
        request = wait_permission()
        asked = {"type": "permission_requested", "requestId": request, "kind": "command"}
        allowed = {"type": "permission_resolved", "requestId": request, "choice": "allow_once", "reason": "explicit"}
        assert view(agent, "--filter", "PeRmIsSiOnS", scope=scope)["items"] == [asked]
        token = (home / "runtime/local-credential").read_text().strip()
        with Wire(endpoint["listen"], token, "logs-compat-fixture") as wire:
            assert wire.server_info["features"]["pilsnerProjectedLogActivity"] is True
            options = {"agentId": agent, "projection": "projected", "direction": "tail", "limit": 50}
            wire.send("fetch_agent_timeline_request", requestId="app-timeline", **options)
            app = wire.receive("fetch_agent_timeline_response", "app-timeline")
            assert app["error"] is None
            assert app["agent"]["pendingPermissions"][0]["id"] == request
            assert all(row["item"]["type"] in ("user_message", "assistant_message") for row in app["entries"])
            wire.send("fetch_agent_timeline_request", requestId="log-timeline", logActivity=True, **options)
            log = wire.receive("fetch_agent_timeline_response", "log-timeline")
            assert log["error"] is None and log["agent"] is None
            assert asked in [row["item"] for row in log["entries"]]
            assert all(secret not in json.dumps(log) for secret in (PRIVATE, TOOL_PRIVATE, NOTE_PRIVATE))
        assert raw("permit", "allow", agent, request, scope=scope)
        assert raw("wait", agent)["status"] == "idle"
        wait_for(lambda: view(agent, "--filter", "permission")["items"] == [asked, allowed])
        old_tool = view(agent, "--filter", "tools")["items"]
        assert [item["status"] for item in old_tool] == ["running", "completed"], old_tool
        assert {item["name"] for item in old_tool} == {"Bash"}
        assert old_tool[0]["callId"] == old_tool[1]["callId"]
        assert "[Bash] completed" in call("logs", agent, "--filter", "tools")
        assert "[Permission] allowed once" in call("logs", agent, "--filter", "permissions")
        assert view(agent, "--filter", "tools", "--since", "9999-01-01T00:00:00Z")["items"] == []
        assert view(agent, "--filter", "permissions", "--tail", "1")["items"] == [allowed]

        raw("send", agent, "paged")
        assert raw("wait", agent)["status"] == "idle"
        assert view(agent, "--filter", "tools", "--tail", "1")["items"] == old_tool[-1:]
        assert view(agent, "--filter", "permissions", "--tail", "2")["items"] == [asked, allowed]

        with out.open("w") as stdout, err.open("w") as stderr:
            process = subprocess.Popen(
                [binary, "--home", home, "-o", "json", "logs", agent[:-6], "--follow",
                 "--tail", "1", "--filter", "permissions"],
                cwd=checkout, env={**env, **scope}, stdout=stdout, stderr=stderr,
            )
        try:
            wait_for(lambda: allowed["requestId"] in out.read_text())
            restarted = daemon.restart()
            assert restarted["serverId"] == endpoint["serverId"]
            raw("send", agent, "second approval")
            second = wait_permission()
            wait_for(lambda: second in out.read_text())
            assert raw("permit", "deny", agent, second, "--message", NOTE_PRIVATE, scope=scope)
            assert raw("wait", agent)["status"] == "idle"
            wait_for(lambda: '"choice":"deny"' in out.read_text())
            process.send_signal(signal.SIGINT)
            assert process.wait(timeout=10) == 0, err.read_text()
            assert not err.read_text()
            found = [json.loads(line) for line in out.read_text().splitlines()]
            assert found == [
                allowed, {**asked, "requestId": second},
                {**allowed, "requestId": second, "choice": "deny"},
            ], found
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)

        all_items = view(agent, "--tail", "1000")["items"]
        tools = [item for item in all_items if item["type"] == "tool_call"]
        assert [item["status"] for item in tools] == ["running", "completed", "running", "failed"], tools
        assert len({item["callId"] for item in tools}) == 2
        assert all(not item["type"].startswith("permission_") for item in view(agent, "--filter", "text")["items"])
        all_projected = json.dumps(all_items) + out.read_text()
        assert all(secret not in all_projected for secret in (PRIVATE, TOOL_PRIVATE, NOTE_PRIVATE))
        legacy = raw("logs", agent)
        assert all(not row["kind"].startswith("permission_") for row in legacy)
        assert any(row["kind"] == "native" and TOOL_PRIVATE in json.dumps(row) for row in legacy)
        with sqlite3.connect(f"file:{home / 'data/pilsner.db'}?mode=ro", uri=True) as db:
            approval_rows = list(db.execute(
                "SELECT kind,data FROM timeline WHERE agent_id=? AND kind LIKE 'permission_%' ORDER BY seq",
                (agent,),
            ))
        assert [(kind, set(json.loads(data))) for kind, data in approval_rows] == [
            ("permission_requested", {"requestId", "kind"}),
            ("permission_resolved", {"requestId", "choice", "reason"}),
        ] * 2
        assert all(secret not in str(approval_rows) for secret in (PRIVATE, NOTE_PRIVATE))
        print("PASS: safe tool and permission history, filtered pagination and reconnect without replay")


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--provider":
        assert sys.argv[3] == "app-server"
        provider(Path(sys.argv[2]))
    elif len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="pilsner-agent-logs-") as tmp:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(tmp))
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
