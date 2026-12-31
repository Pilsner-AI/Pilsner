#!/usr/bin/env python3
"""Verify native history suffix import through concurrent CLI and graphical reloads."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

THREAD = "reload-history-fixture-thread"
LOCAL_TURN = "reload-history-local-turn"
EXTERNAL_TURN = "reload-history-external-turn"
PROMPT = "Repeat the same fixture prompt"
LOCAL_REPLY = "Local fixture reply"
EXTERNAL_REPLY = "External fixture reply"
LOCAL_SUMMARY = "Compare the local fixture."
EXTERNAL_SUMMARY = "Compare the external fixture."
SECOND_PARTS = ["Verify ", "the result."]


def wait_for(test, description, seconds=15):
    deadline = time.monotonic() + seconds
    while not test():
        assert time.monotonic() < deadline, description
        time.sleep(0.025)


def provider(root):
    journal = root / "provider.jsonl"
    local = root / "native-local.json"

    def emit(**fields):
        print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

    def event(method, **params):
        emit(method=method, params={"threadId": THREAD, **params})

    def log(method, **fields):
        with journal.open("a", encoding="utf-8") as output:
            print(json.dumps({"pid": os.getpid(), "method": method, **fields}), file=output)

    def reasoning(turn_id, summary):
        return {"type": "reasoning", "id": f"{turn_id}-summary", "summary": summary, "content": []}

    def turn(turn_id, prompt, response, summary):
        return {
            "id": turn_id, "status": "completed",
            "items": [
                {"type": "userMessage", "id": f"{turn_id}-user",
                 "content": [{"type": "text", "text": prompt}]},
                reasoning(turn_id, [summary]),
                {"type": "agentMessage", "id": f"{turn_id}-assistant", "text": response},
            ],
        }

    gated = False
    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        params = request.get("params", {})
        if method == "initialized":
            continue
        if method == "initialize":
            log(method)
            result = {"userAgent": "codex/0.159.0"}
        elif method == "thread/start":
            log(method)
            result = {"thread": {"id": THREAD}}
        elif method == "turn/start":
            assert params["threadId"] == THREAD and not local.exists(), request
            prompt = "".join(part["text"] for part in params["input"] if part["type"] == "text")
            assert prompt == PROMPT, request
            log(method, prompt=prompt)
            local.write_text(json.dumps(turn(LOCAL_TURN, prompt, LOCAL_REPLY, LOCAL_SUMMARY)), encoding="utf-8")
            emit(id=request["id"], result={"turn": {"id": LOCAL_TURN}})
            event("turn/started", turn={"id": LOCAL_TURN})
            event("item/started", turnId=LOCAL_TURN, item=reasoning(LOCAL_TURN, []))
            for delta in ("Compare the local ", "fixture."):
                event("item/reasoning/summaryTextDelta", turnId=LOCAL_TURN,
                      itemId=f"{LOCAL_TURN}-summary", summaryIndex=0, delta=delta)
            event("item/completed", turnId=LOCAL_TURN, item=reasoning(LOCAL_TURN, [LOCAL_SUMMARY]))
            if not (root / "drop-local-reply").exists():
                for delta in ("Local fixture ", "reply"):
                    event("item/agentMessage/delta", turnId=LOCAL_TURN,
                          itemId=f"{LOCAL_TURN}-assistant", delta=delta)
            event("turn/completed", turn={"id": LOCAL_TURN, "status": "completed"})
            continue
        elif method == "thread/read":
            assert params["threadId"] == THREAD, request
            include = params["includeTurns"]
            log(method, includeTurns=include)
            if not gated and not (root / "release-read").exists():
                assert include is False
                (root / "read-blocked").touch()
                wait_for(lambda: (root / "release-read").exists(), "history read was never released")
                gated = True
            thread = {"id": THREAD, "status": {"type": "idle"}, "historyMode": "legacy"}
            if include:
                first = json.loads(local.read_text(encoding="utf-8"))
                external = turn(EXTERNAL_TURN, PROMPT, EXTERNAL_REPLY, EXTERNAL_SUMMARY)
                parts = ["".join(SECOND_PARTS)] if (root / "diverge").exists() else SECOND_PARTS
                external["items"].insert(2, reasoning("second", parts))
                thread["turns"] = [first, external]
            result = {"thread": thread}
        else:
            raise AssertionError(request)
        emit(id=request["id"], result=result)


def exercise(binary, root, *, missing_reply=False):
    home, checkout = root / "home", root / "checkout"
    for directory in (home, checkout):
        directory.mkdir(mode=0o700)
    if missing_reply:
        (root / "drop-local-reply").touch()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": sys.executable, "probe": False,
                      "args": ["-B", str(Path(__file__).resolve()), "--provider", str(root)]},
            **{name: {"disabled": True}
               for name in ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }), encoding="utf-8")
    env = {
        "PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2",
    }
    argv = [binary, "--home", home]
    options = {"cwd": checkout, "env": env, "text": True}

    def call(*args, flags=("--json",)):
        reply = subprocess.run([*argv, *flags, *args], **options, capture_output=True, timeout=45)
        assert reply.returncode == 0 and not reply.stderr, (args, reply)
        return json.loads(reply.stdout)

    def calls():
        return [json.loads(row) for row in (root / "provider.jsonl").read_text().splitlines()]

    def raw_logs(agent):
        return call("rpc", "agent.logs", json.dumps({"id": agent}))

    def visible_text(agent):
        rows = call("agent", "logs", agent, "--filter", "text", flags=("-o", "json"))
        return [row["text"] for row in rows["items"]]

    def connect(endpoint, client_id):
        token = (home / "runtime/local-credential").read_text().strip()
        return Wire(endpoint["listen"], token, client_id)

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        workspace = call("workspace", "create", checkout)["id"]
        agent = call("rpc", "agent.create", json.dumps({
            "workspaceId": workspace, "provider": "codex", "title": "Reload history fixture",
        }))["id"]
        call("send", agent, PROMPT)
        assert call("wait", agent)["sessionId"] == THREAD
        assert visible_text(agent) == [PROMPT, LOCAL_SUMMARY] + ([] if missing_reply else [LOCAL_REPLY])
        original = raw_logs(agent)
        before = calls()
        assert [entry["method"] for entry in before] == ["initialize", "thread/start", "turn/start"]
        receipt = {"agentId": agent, "status": "reloaded", "timelineSize": 7}

        with connect(endpoint, "reload-history-concurrent") as wire:
            cli = subprocess.Popen([*argv, "--json", "agent", "reload", agent], **options,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            try:
                wait_for(lambda: (root / "read-blocked").exists(), "first reload did not read history")
                assert cli.poll() is None
                wire.send("refresh_agent_request", agentId=agent, requestId="concurrent")
                # The same socket remains responsive while the native read is blocked.
                wire.send("ping", requestId="during-history")
                wire.receive("pong", "during-history", timeout=5)
                wire.send("fetch_agent_request", agentId=agent, requestId="agent-during-history")
                wire.receive("fetch_agent_response", "agent-during-history", timeout=5)
                assert cli.poll() is None
                (root / "release-read").touch()
                graphical = wire.receive("status", "concurrent", timeout=15)
                stdout, stderr = cli.communicate(timeout=15)
                assert cli.returncode == 0 and not stderr, (stdout, stderr)
                assert json.loads(stdout) == receipt
            finally:
                (root / "release-read").touch()
                if cli.poll() is None:
                    cli.kill()
                    cli.communicate(timeout=5)

        assert graphical["agentId"] == agent and graphical["status"] == "agent_refreshed", graphical
        assert graphical["timelineSize"] == 7 and not graphical.get("historyDiverged"), graphical
        reads = calls()[len(before):]
        assert [entry["method"] for entry in reads] == [
            "initialize", "thread/read", "thread/read", "thread/read",
        ], reads
        assert [entry["includeTurns"] for entry in reads[1:]] == [False, True, False], reads
        assert {entry["pid"] for entry in reads} == {reads[0]["pid"]}, reads
        assert reads[0]["pid"] != before[0]["pid"], reads
        full = raw_logs(agent)
        assert full[:len(original)] == original
        suffix = full[len(original):]
        if missing_reply:
            repaired, *suffix = suffix
            assert repaired["kind"] == "assistant_message" and repaired["data"] == {
                "text": LOCAL_REPLY, "recoveredCodexTurnId": LOCAL_TURN,
            }, repaired
        assert [row["kind"] for row in suffix] == [
            "user_message", "native", "reasoning_delta", "native", "reasoning_delta", "native",
            "text_delta", "completed",
        ], suffix
        assert suffix[2]["data"]["text"] == EXTERNAL_SUMMARY
        recovered = suffix[3]["data"]["payload"]["params"]
        assert recovered["turnId"] == EXTERNAL_TURN
        assert recovered["item"] == {"type": "reasoning", "id": f"{EXTERNAL_TURN}-summary",
                                     "summary": [EXTERNAL_SUMMARY], "content": []}
        assert suffix[4]["data"]["text"] == "".join(SECOND_PARTS)
        assert suffix[5]["data"]["payload"]["params"]["item"] == {
            "type": "reasoning", "id": "second-summary", "summary": SECOND_PARTS, "content": []}
        assert visible_text(agent) == [PROMPT, LOCAL_SUMMARY, LOCAL_REPLY,
                                       PROMPT, EXTERNAL_SUMMARY, "".join(SECOND_PARTS), EXTERNAL_REPLY]

        endpoint = host.restart()
        assert call("agent", "reload", agent) == receipt
        assert raw_logs(agent) == full

        (root / "diverge").touch()
        with connect(endpoint, "reload-history-divergence") as wire:
            wire.send("refresh_agent_request", agentId=agent, requestId="diverged")
            diverged = wire.receive("status", "diverged", timeout=15)
        assert diverged["agentId"] == agent and diverged["status"] == "agent_refreshed", diverged
        assert diverged["historyDiverged"] is True and diverged["timelineSize"] == 7, diverged
        assert raw_logs(agent) == full
        assert [entry["prompt"] for entry in calls() if entry["method"] == "turn/start"] == [PROMPT]
        print("PASS: concurrent reload shares one read, preserves both public summaries, and refuses changed part boundaries"
              + ("; missing final reply restored exactly once" if missing_reply else ""))


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--provider":
        assert sys.argv[3] == "app-server"
        provider(Path(sys.argv[2]))
    elif len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="pilsner-reload-history-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
        with tempfile.TemporaryDirectory(prefix="pilsner-missing-reply-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve(), missing_reply=True)
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
