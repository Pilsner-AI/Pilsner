#!/usr/bin/env python3
"""Exercise local completion callbacks with an isolated Codex protocol peer."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost

UNTRUSTED = "SECRET: untrusted provider text and failure details"


def provider(root):
    agent = os.environ["PILSNER_AGENT_ID"]
    thread, turn = f"thread-{agent}", f"turn-{os.getpid()}"

    def emit(**value):
        print(json.dumps({"jsonrpc": "2.0", **value}), flush=True)

    def finish(status):
        emit(method="turn/completed", params={"threadId": thread, "turn": {
            "id": turn, "status": status, "error": {"message": UNTRUSTED},
        }})

    with (root / f"{agent}.jsonl").open("a") as journal:
        for line in sys.stdin:
            message = json.loads(line)
            method, args = message["method"], message.get("params", {})
            if method == "initialized":
                continue
            result = {}
            if method == "initialize":
                result = {"userAgent": "codex/0.159.0"}
            elif method in ("thread/start", "thread/resume"):
                result = {"thread": {"id": thread}}
            elif method in ("turn/start", "turn/steer"):
                prompt = args["input"][0]["text"]
                print(json.dumps({"method": method, "prompt": prompt}), file=journal, flush=True)
                if method == "turn/start":
                    emit(id=message["id"], result={"turn": {"id": turn}})
                    emit(method="item/agentMessage/delta", params={
                        "threadId": thread, "turnId": turn, "delta": UNTRUSTED,
                    })
                    if not prompt.startswith("hold:"):
                        finish("failed" if prompt.startswith("fail:") else "completed")
                else:
                    emit(id=message["id"], result={})
                    if prompt.startswith("release"):
                        finish("completed")
                continue
            elif method == "turn/interrupt":
                emit(id=message["id"], result={})
                finish("interrupted")
                continue
            else:
                raise AssertionError(method)
            emit(id=message["id"], result=result)


def exercise(binary, root):
    home, cwd = root / "home", root / "workspace"
    home.mkdir(mode=0o700)
    cwd.mkdir()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": sys.executable, "probe": False,
                      "args": ["-B", str(Path(__file__).resolve()), "--provider", str(root)],
                      "models": [{"id": "fixture"}]},
            **{name: {"disabled": True} for name in
               ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }))
    env = {"HOME": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TMPDIR": tempfile.gettempdir(), "GIT_CONFIG_NOSYSTEM": "1",
           "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}

    def cli(*args):
        out = subprocess.run([binary, "--home", home, "--json", *args], env=env,
                             text=True, capture_output=True, timeout=65)
        assert out.returncode == 0, (args, out.stderr)
        return json.loads(out.stdout)

    def rpc(method, **args):
        return cli("rpc", method, json.dumps(args))

    def tool(name, actor=None, **args):
        data = [
            {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": {"name": "notify-fixture", "version": "1"},
            }},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/call",
             "params": {"name": name, "arguments": args}},
        ]
        context = {**env, "PILSNER_AGENT_ID": actor} if actor is not None else env
        out = subprocess.run([binary.with_name("pilsner-mcp"), "--home", home, "--cli", binary],
                             env=context, input="".join(json.dumps(row) + "\n" for row in data),
                             text=True, capture_output=True, timeout=65)
        assert out.returncode == 0, out.stderr
        reply = json.loads(out.stdout.splitlines()[-1])
        output = reply["result"]
        assert not output["isError"], reply
        return output["structuredContent"]

    def until(check):
        deadline = time.monotonic() + 45
        while time.monotonic() < deadline:
            if answer := check():
                return answer
            time.sleep(0.06)
        raise AssertionError(f"timed out: {check}")

    def prompts(agent, method="turn/start"):
        path = root / f"{agent}.jsonl"
        rows = path.read_text().splitlines() if path.exists() else []
        return [row["prompt"] for line in rows if (row := json.loads(line))["method"] == method]

    def wait_turn(agent, prefix):
        return until(lambda: any(prompt.startswith(prefix) for prompt in prompts(agent)))

    with FixtureHost(binary, home, env) as host:
        host.start()
        workspace = cli("workspace", "create", cwd)["id"]
        caller, target = [
            rpc("agent.create", workspaceId=workspace, provider="codex", title=title)["id"]
            for title in ("Caller", f"Target {UNTRUSTED}")
        ]

        def send(prompt, actor=caller, **args):
            return tool("send_agent_prompt", actor, agentId=target, prompt=prompt, **args)

        def notices():
            return [p for p in prompts(caller) if p.startswith("Agent completion notice:")]

        def expect(target_id, status, message=None):
            fragment = f"agent {target_id} {status}"
            return until(lambda: next(
                (n for n in notices() if fragment in n and (message is None or message in n)),
                None,
            ))

        fast = send("finish immediately", idempotencyKey="fast")
        assert "completion notice" in fast["guidance"], fast
        expect(target, "completed", fast["messageId"])
        assert send("finish immediately", idempotencyKey="fast")["messageId"] == fast["messageId"]
        quiet = send("finish quietly", notifyOnFinish=False, activeTurnBehavior="queue")
        wait_turn(target, "finish quietly")

        send("hold: existing turn", None)
        wait_turn(target, "hold: existing turn")
        queued = send("finish from queue", activeTurnBehavior="queue", notifyOnFinish=True)
        assert queued["deliveryStatus"] == "queued"
        assert not any(queued["messageId"] in n for n in notices())
        # An agent sender cannot steer past an earlier queued agent message.
        # The standalone owner controls the existing turn in this fixture.
        release = send("release existing turn", actor=None, activeTurnBehavior="steer")
        assert release["disposition"] == "steered", release
        expect(target, "completed", queued["messageId"])

        failed = send("fail: synthetic error", activeTurnBehavior="queue")
        expect(target, "failed", failed["messageId"])

        send("hold: cancellation", None)
        wait_turn(target, "hold: cancellation")
        steered = send("guidance in running turn", activeTurnBehavior="steer")
        assert steered["disposition"] == "steered", steered
        held = send("held until promotion", activeTurnBehavior="queue")
        assert tool("cancel_agent", agentId=target)["success"]
        expect(target, "cancelled", steered["messageId"])
        assert rpc("queue.list", id=target)[0]["held"]
        rpc("queue.promote", id=target, messageId=held["messageId"])
        wait_turn(target, "held until promotion")

        create = {"title": "Child", "provider": "codex/fixture",
                  "initialPrompt": "child finishes immediately", "idempotencyKey": "child"}
        child = tool("create_agent", caller, **create)
        assert "completion notice" in child["guidance"], child
        expect(child["agentId"], "completed")
        assert tool("create_agent", caller, **create)["agentId"] == child["agentId"]
        silent_child = tool("create_agent", caller, **{
            **create, "idempotencyKey": "silent-child", "notifyOnFinish": False,
        })
        wait_turn(silent_child["agentId"], "child finishes immediately")

        active = send("hold: restart", activeTurnBehavior="queue", idempotencyKey="restart-active")
        wait_turn(target, "hold: restart")
        pending = send("finish after restart", activeTurnBehavior="queue",
                       idempotencyKey="restart-queued")
        host.restart()
        assert send("hold: restart", activeTurnBehavior="queue",
                    idempotencyKey="restart-active")["messageId"] == active["messageId"]
        assert send("finish after restart", activeTurnBehavior="queue",
                    idempotencyKey="restart-queued")["messageId"] == pending["messageId"]
        rows = rpc("queue.list", id=target)
        assert [(r["id"], r["held"]) for r in rows] == [(pending["messageId"], True)], rows
        rpc("queue.promote", id=target, messageId=pending["messageId"])
        wait_turn(target, "finish after restart")
        last = send("final control notification", activeTurnBehavior="queue")
        expect(target, "completed", last["messageId"])

        observed = notices()
        assert len(observed) == 6 and len(set(observed)) == 6, observed
        assert all(UNTRUSTED not in notice for notice in observed), observed
        suppressed = (quiet["messageId"], held["messageId"], silent_child["agentId"],
                      active["messageId"], pending["messageId"])
        assert all(token not in notice for token in suppressed for notice in observed), observed
        print("PASS: local notices follow admitted turns, survive receipt replay without duplication, "
              "omit provider text, and expire safely when held or restarted")


if __name__ == "__main__":
    if len(sys.argv) > 2 and sys.argv[1] == "--provider":
        provider(Path(sys.argv[2]))
    else:
        with tempfile.TemporaryDirectory(prefix="pilsner-mcp-notify-") as temp:
            exercise(Path(sys.argv[1]).resolve(), Path(temp))
