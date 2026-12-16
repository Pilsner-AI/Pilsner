#!/usr/bin/env python3
"""Exercise agent reload without replaying prompts or replacing the native session."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from mcp_fixture import FixtureHost

NAME = "Reload Fixture"
THREAD = "reload-fixture-thread"
FIRST = "Record the initial exchange"
HOLD = "Hold this turn until reload"
QUEUED = "Never dispatch the held prompt"
AFTER = "Continue the original session"


def provider(root):
    active = None

    def emit(**frame):
        print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)

    def event(method, **params):
        emit(method=method, params={"threadId": THREAD, **params})

    def record(method, **fields):
        with (root / "native.jsonl").open("a", encoding="utf-8") as log:
            print(json.dumps({"method": method, **fields}), file=log)

    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        params = request.get("params", {})
        if method == "initialized":
            continue
        if method == "initialize":
            emit(id=request["id"], result={"userAgent": "codex/0.159.0"})
        elif method in ("thread/start", "thread/resume"):
            if method == "thread/resume":
                assert params["threadId"] == THREAD
            record(method, thread=THREAD)
            emit(id=request["id"], result={"thread": {"id": THREAD}})
        elif method == "thread/read":
            assert params["threadId"] == THREAD
            record(method)
            rows = [json.loads(line) for line in (root / "native.jsonl").read_text().splitlines()]
            thread = {"id": THREAD, "status": {"type": "idle"}}
            if params["includeTurns"]:
                thread["turns"] = [{
                    "id": row["turn"], "status": "completed",
                    "items": [
                        {"type": "userMessage", "id": "user-" + row["turn"],
                         "content": [{"type": "text", "text": row["prompt"]}]},
                        {"type": "agentMessage", "id": "reply-" + row["turn"],
                         "text": "Synthetic reply"},
                    ]
                } for row in rows if row["method"] == "turn/start"]
            emit(id=request["id"], result={"thread": thread})
        elif method == "turn/start":
            assert params["threadId"] == THREAD and active is None
            prompt = "".join(block["text"] for block in params["input"] if block["type"] == "text")
            active = uuid4().hex
            record(method, thread=THREAD, prompt=prompt, turn=active)
            emit(id=request["id"], result={"turn": {"id": active}})
            event("turn/started", turn={"id": active})
            if prompt != HOLD:
                for delta in ("Synthetic ", "reply"):
                    event("item/agentMessage/delta", turnId=active, delta=delta)
                event("turn/completed", turn={"id": active, "status": "completed"})
                active = None
        elif method == "turn/interrupt":
            assert active and params["turnId"] == active
            record(method, thread=THREAD)
            emit(id=request["id"], result={})
            event("turn/completed", turn={"id": active, "status": "interrupted"})
            active = None
        else:
            raise AssertionError(request)


def exercise(binary, root):
    home, checkout = root / "home", root / "checkout"
    for directory in (home, checkout):
        directory.mkdir(mode=0o700)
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

    def call(*args, fail=False, flags=("--json",)):
        reply = subprocess.run(
            [binary, "--home", home, *flags, *args], cwd=checkout, env=env,
            capture_output=True, text=True, timeout=30,
        )
        if fail:
            assert reply.returncode != 0 and not reply.stdout.strip(), (args, reply)
            return reply.stderr
        assert reply.returncode == 0 and not reply.stderr, (args, reply)
        return json.loads(reply.stdout) if flags == ("--json",) else reply.stdout

    def rpc(action, **args):
        return call("rpc", action, json.dumps(args))

    def events():
        journal = root / "native.jsonl"
        if not journal.exists():
            return []
        return [json.loads(row) for row in journal.read_text(encoding="utf-8").splitlines()
                if row.endswith("}")]

    def prompts():
        return [entry["prompt"] for entry in events() if entry["method"] == "turn/start"]

    def wait_for(check, reason):
        deadline = time.monotonic() + 20
        while not check():
            assert time.monotonic() < deadline, (reason, events())
            time.sleep(0.05)

    with FixtureHost(binary, home, env) as host:
        host.start()
        workspace = call("workspace", "create", checkout)["id"]
        agent = rpc("agent.create", workspaceId=workspace, provider="codex", title=NAME)["id"]
        call("send", agent, FIRST)
        assert call("wait", agent)["sessionId"] == THREAD
        first_timeline = rpc("agent.logs", id=agent)
        assert first_timeline and prompts() == [FIRST]

        def reload(selector):
            reply = call("agent", "reload", selector)
            assert set(reply) == {"agentId", "status", "timelineSize"}, reply
            assert reply["agentId"] == agent and reply["status"] == "reloaded", reply
            assert type(reply["timelineSize"]) is int and reply["timelineSize"] >= 0, reply
            return reply["timelineSize"]

        missing = json.loads(call("agent", "reload", "agt_nonexistent", fail=True))["error"]
        assert missing["code"] == "AGENT_NOT_FOUND", missing
        assert "not found" in missing["message"].lower(), missing
        # The two text deltas form one reply row alongside the user prompt.
        assert reload(NAME) == 2
        assert any(row["method"] == "thread/read" for row in events())
        assert call("agent", "reload", NAME, flags=("--quiet",)).strip() == agent
        table = call("agent", "reload", agent, flags=())
        assert agent in table and "reloaded" in table.lower() and "2" in table.replace(agent, ""), table
        assert rpc("agent.logs", id=agent) == first_timeline
        assert prompts() == [FIRST]

        call("send", agent, HOLD)
        wait_for(lambda: prompts() == [FIRST, HOLD], "running turn did not reach the provider")
        call("send", agent, "--active-turn-behavior", "queue", QUEUED)
        pending = call("queue", "list", agent)
        assert len(pending) == 1 and not pending[0]["held"], pending
        # The interrupted turn adds a user row and no visible reply.
        assert reload(agent[:-6]) == 3
        wait_for(lambda: any(entry["method"] == "turn/interrupt" for entry in events()),
                 "reload did not interrupt the running turn")
        held = call("queue", "list", agent)
        assert len(held) == 1 and held[0]["id"] == pending[0]["id"] and held[0]["held"], held
        assert call("wait", agent)["status"] == "idle"
        assert prompts() == [FIRST, HOLD]

        call("agent", "archive", agent)
        call("workspace", "archive", workspace)
        assert rpc("agent.get", id=agent)["archived"]
        assert call("workspace", "inspect", workspace)["archived"]
        host.restart()

        saved_timeline = rpc("agent.logs", id=agent)
        assert saved_timeline[:len(first_timeline)] == first_timeline
        assert reload(agent) == 3
        assert rpc("agent.logs", id=agent) == saved_timeline
        assert not rpc("agent.get", id=agent)["archived"]
        assert call("workspace", "inspect", workspace)["archived"]
        assert "inactive agent or workspace" in call("queue", "list", agent, fail=True)
        assert prompts() == [FIRST, HOLD]

        call("workspace", "restore", workspace)
        assert call("queue", "list", agent) == held
        call("queue", "remove", agent, held[0]["id"])
        call("send", agent, AFTER)
        assert call("wait", agent)["sessionId"] == THREAD
        history = events()
        assert prompts() == [FIRST, HOLD, AFTER], history
        assert [entry["thread"] for entry in history if entry["method"] == "thread/start"] == [THREAD]
        assert any(entry == {"method": "thread/resume", "thread": THREAD} for entry in history)
        assert sum(entry["method"] == "turn/interrupt" for entry in history) == 1
        print("PASS: reload visibility, interrupted turn, held queue, independent restore and native resume")


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--provider":
        assert sys.argv[3] == "app-server"
        provider(Path(sys.argv[2]))
    elif len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="pilsner-agent-reload-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
