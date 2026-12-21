#!/usr/bin/env python3
"""Exercise legacy and typed finish waits against isolated providers and SSH fixtures."""
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


PRIVATE = "synthetic-private-approval"
LEGACY_ID = "12345678-abcd-1234-abcd-012345678901"


def fake_provider(root):
    agent = os.environ["PILSNER_AGENT_ID"]
    for line in sys.stdin:
        request = json.loads(line)
        method = request.get("method")
        if method == "initialized":
            continue

        def reply(**result):
            print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)

        def event(method, **params):
            print(json.dumps({"jsonrpc": "2.0", "method": method, "params": params}), flush=True)

        thread = f"thread-{agent}"
        if method == "initialize":
            reply(userAgent="wait-fixture")
        elif method in ("thread/start", "thread/resume"):
            reply(thread={"id": thread})
        elif method == "turn/start":
            prompt = request["params"]["input"][0]["text"]
            turn = f"turn-{prompt}"
            reply(turn={"id": turn})
            if prompt == "approval":
                payload = {"threadId": thread, "turnId": turn, "command": PRIVATE, "itemId": "fixture-tool"}
                print(json.dumps({"jsonrpc": "2.0", "id": PRIVATE,
                                  "method": "item/commandExecution/requestApproval", "params": payload}), flush=True)
                continue
            if prompt == "hold":
                (root / "held").touch()
                end = time.monotonic() + 20
                while not (root / "release").exists():
                    assert time.monotonic() < end
                    time.sleep(.02)
            if prompt != "fail":
                event("item/agentMessage/delta", threadId=thread, turnId=turn, itemId="m1", delta=f"Reply to {prompt}")
            state = {"id": turn, "status": "failed" if prompt == "fail" else "completed"}
            if prompt == "fail":
                state["error"] = {"message": "synthetic provider failure"}
            event("turn/completed", threadId=thread, turn=state)
        elif method is None:
            assert request["id"] == PRIVATE and request["result"]["decision"] == "decline"
            event("turn/completed", threadId=thread, turn={"id": "turn-approval", "status": "completed"})
        else:
            raise AssertionError(method)


def fake_ssh():
    args = shlex.split(sys.argv[-1])
    assert args[0] == "pilsner" and args[-1] == "ssh-stdio", args
    if not os.environ.get("WAIT_FIXTURE_LEGACY"):
        executable = os.environ["WAIT_FIXTURE_BINARY"]
        os.execv(executable, [executable, *args[1:]])

    def send(value):
        body = json.dumps(value).encode()
        sys.stdout.buffer.write(len(body).to_bytes(4, "big") + body)
        sys.stdout.buffer.flush()

    def recv():
        length = int.from_bytes(sys.stdin.buffer.read(4), "big")
        return json.loads(sys.stdin.buffer.read(length))["message"] if length else None

    def answer(request, kind, **payload):
        send({"type": "session", "message": {"type": kind, "payload": {
            "requestId": request["requestId"], **payload,
        }}})

    send({"type": "pilsner.ssh.ready", "version": 1, "serverInfo": {"status": "server_info", "serverId": "legacy"}})
    wait = recv()
    if wait is None:
        return
    assert wait["type"] == "wait_for_finish_request" and wait["agentId"] == "12345678"
    assert "pilsnerRecord" not in wait
    answer(wait, "wait_for_finish_response", status="idle", final={"id": LEGACY_ID, "title": "Older fixture"},
           lastMessage="old reply", error=None)
    timeline = recv()
    if timeline is None:
        return
    assert timeline["type"] == "fetch_agent_timeline_request" and timeline["agentId"] == LEGACY_ID
    assert "logActivity" not in timeline
    if os.environ.get("WAIT_FIXTURE_UNRELATED_HISTORY"):
        answer(timeline, "fetch_agent_timeline_response", agentId="unrelated",
               projection="projected", entries=[{"item": {"type": "assistant_message", "text": PRIVATE}}],
               error=None)
    else:
        answer(timeline, "fetch_agent_timeline_response", agentId=LEGACY_ID, projection="projected",
               entries=[{"item": {"type": "assistant_message", "text": "Older host history"}}], error=None)
    assert recv() is None


def exercise(binary, root):
    home, checkout = root / "home", root / "checkout"
    home.mkdir(mode=0o700)
    checkout.mkdir()
    fixture = str(Path(__file__).resolve())
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"codex": {"command": sys.executable, "probe": False,
                                "args": ["-B", fixture, "--provider", str(root)]}},
    }))
    ssh = root / "fake-ssh"
    ssh.write_text(f'#!/bin/sh\nexec {shlex.quote(sys.executable)} -B {shlex.quote(fixture)} --ssh "$@"\n')
    ssh.chmod(0o700)
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2",
           "PILSNER_SSH_EXECUTABLE": str(ssh), "WAIT_FIXTURE_BINARY": str(binary)}
    remote = ("--host", f"ssh://fixture?home={home}")

    def call(*args, extra=None, fail=False):
        result = subprocess.run([binary, "--home", home, *args], cwd=checkout,
                                env={**env, **(extra or {})}, capture_output=True, text=True, timeout=30)
        if fail:
            assert result.returncode == 1 and not result.stdout, (args, result)
            return result.stderr
        assert result.returncode == 0 and not result.stderr, (args, result)
        return result.stdout

    def raw(*args, **kwargs):
        return json.loads(call("--json", *args, **kwargs))

    def typed(target, *args, **kwargs):
        return json.loads(call("agent", "wait", target, "-o", "json", *args, **kwargs))

    def expect(view, agent, status, text):
        assert set(view) == {"agentId", "status", "message"}, view
        assert view["agentId"] == agent and view["status"] == status and text in view["message"], view

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        workspace = raw("workspace", "create", checkout, "--name", "First")["id"]
        other = raw("workspace", "create", checkout, "--name", "Other")["id"]

        def run(work, prompt, title):
            return raw("run", "--workspace", work, "--no-wait", "--title", title, prompt)["id"]

        main = run(workspace, "first", "Unique wait title")
        foreign = run(other, "sensitive-foreign", "Outside")
        prefix = main[:-6]
        state = raw("wait", prefix)
        assert state["id"] == main and state["status"] == "idle" and state["lastMessage"] == "Reply to first"
        assert "agentId" not in state and "message" not in state
        expect(typed("Unique wait title"), main, "idle", "Last 5 activity items:\n[You] first\nReply to first")
        assert call("wait", prefix, "--quiet") == main + "\n"
        plain = call("wait", prefix)
        assert main in plain and "idle" in plain and "Reply to first" in plain
        expect(json.loads(call("--format", "json", "wait", prefix)), main, "idle", "Reply to first")

        scope = {"PILSNER_WORKSPACE_ID": workspace, "PILSNER_AGENT_SERVER_ID": endpoint["serverId"]}
        expect(typed("agt_", extra=scope), main, "idle", "Reply to first")
        expect(typed(prefix, extra={"PILSNER_AGENT_ID": main}), main, "idle", "Reply to first")
        expect(json.loads(call(*remote, "wait", prefix, "-o", "json", extra=scope)),
               main, "idle", "Reply to first")
        assert "different host" in call(*remote, "wait", prefix,
                                        extra={**scope, "PILSNER_AGENT_SERVER_ID": "foreign"}, fail=True)
        assert "cannot verify" in call(*remote, "wait", prefix,
                                       extra={"PILSNER_WORKSPACE_ID": workspace}, fail=True)
        detail = call("wait", prefix, "-o", "json", extra={**scope, "PILSNER_AGENT_ID": foreign}, fail=True)
        assert json.loads(detail)["error"]["code"] == "WAIT_FAILED" and "sensitive-foreign" not in detail
        for target in (foreign, foreign[:-6], "missing-id"):
            detail = call("wait", target, "-o", "json", extra=scope, fail=True)
            assert json.loads(detail)["error"]["code"] == "AGENT_NOT_FOUND"
            assert "sensitive-foreign" not in detail
        detail = call("wait", "agt_", "-o", "json", fail=True)
        assert json.loads(detail)["error"]["code"] == "AMBIGUOUS_AGENT_ID"
        assert call("--json", "wait", "missing-id", fail=True)

        held = run(workspace, "hold", "Held")
        before = time.monotonic()
        waiting = typed(held, "--timeout", "1s")
        assert 0.9 <= time.monotonic() - before < 6
        expect(waiting, held, "timeout", f"within 1 second. Run `pilsner wait {held}`")
        assert "[You] hold" in waiting["message"]
        raw_timed = raw("wait", held, "--timeout", "1s")
        assert raw_timed["id"] == held and raw_timed["status"] == "timeout" and raw_timed["lastMessage"] is None
        (root / "release").touch()
        expect(typed(held), held, "idle", "Reply to hold")

        (root / "release").unlink()
        credential = (home / "runtime/local-credential").read_text()
        with Wire(endpoint["listen"], credential, "mixed-waits") as wire:
            wire.send("pilsner.request", action="agent.send.scoped", requestId="send",
                      idempotencyKey="mixed-waits",
                      args={"args": {"id": main, "prompt": "hold", "activeTurnBehavior": "interrupt"}})
            receipt = wire.receive("pilsner.response", "send")["result"]
            assert receipt["accepted"]
            wire.send("wait_for_finish_request", agentId="Unique wait title",
                      requestId="snapshot", timeoutMs=5000)
            wire.send("wait_for_finish_request", agentId=main,
                      requestId="message", timeoutMs=5000, pilsnerMessageId=receipt["messageId"])
            wire.send("ping", requestId="registered")
            wire.receive("pong", "registered", reject_unexpected={"wait_for_finish_response"})
            (root / "release").touch()
            settled = {}
            for _ in range(2):
                reply = wire.receive("wait_for_finish_response")
                settled[reply["requestId"]] = reply
                assert reply["status"] == "idle", reply
            assert settled["snapshot"]["final"]["title"] == "Unique wait title"
            assert settled["snapshot"]["lastMessage"] == "Reply to hold"
            assert settled["message"]["final"] == {"id": main}
            assert settled["message"]["lastMessage"] is None

        approval = run(workspace, "approval", "Approval")
        waiting = typed(approval)
        expect(waiting, approval, "permission", "Agent is waiting for permission")
        assert PRIVATE not in json.dumps(waiting) and "Last 5" not in waiting["message"]
        pending = raw("wait", approval)
        assert pending["status"] == "permission" and pending["pendingPermissions"][0]["id"]
        assert call("wait", approval, "-q") == approval + "\n"
        raw("permit", "deny", approval, pending["pendingPermissions"][0]["id"])

        failed = run(workspace, "fail", "Failure")
        expect(typed(failed), failed, "error", "synthetic provider failure")
        failed_raw = raw("wait", failed)
        assert failed_raw["status"] == "error" and failed_raw["error"] == "synthetic provider failure"
        assert "Last 5" not in typed(failed)["message"]
        print("PASS: wait views, canonical IDs, scope, deadlines and all four outcomes")

    legacy = (*remote, "wait", "12345678")
    old = {"WAIT_FIXTURE_LEGACY": "1"}
    expect(json.loads(call(*legacy, "-o", "json", extra=old)), LEGACY_ID, "idle", "Older host history")
    unrelated = json.loads(call(*legacy, "-o", "json", extra={**old, "WAIT_FIXTURE_UNRELATED_HISTORY": "1"}))
    assert unrelated == {"agentId": LEGACY_ID, "status": "idle", "message": "Agent is idle."}
    assert raw(*legacy, extra=old) == {"id": LEGACY_ID, "title": "Older fixture", "status": "idle", "lastMessage": "old reply"}
    assert call(*legacy, "-q", extra=old) == LEGACY_ID + "\n"
    assert "Update the host" in call(*legacy, extra={**old, "PILSNER_WORKSPACE_ID": "fixture",
                                                   "PILSNER_AGENT_SERVER_ID": "legacy"}, fail=True)
    print("PASS: legacy SSH wait wire, graceful capability handling and raw snapshot")


if __name__ == "__main__":
    if len(sys.argv) > 2 and sys.argv[1] == "--provider":
        fake_provider(Path(sys.argv[2]))
    elif len(sys.argv) > 2 and sys.argv[1] == "--ssh":
        fake_ssh()
    elif len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="pilsner-wait-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
