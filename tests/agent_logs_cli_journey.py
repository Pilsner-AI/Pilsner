#!/usr/bin/env python3
"""Exercise bounded logs and a continuous same-agent stream using a synthetic provider."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost


def provider(root):
    agent = os.environ["PILSNER_AGENT_ID"]
    thread = f"thread-{agent}"

    def emit(**fields):
        print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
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
            emit(method="turn/completed", params={
                "threadId": thread, "turn": {"id": turn, "status": "completed"},
            })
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
        assert call("logs", agent, "--filter", "permission", fail=True)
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


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--provider":
        assert sys.argv[3] == "app-server"
        provider(Path(sys.argv[2]))
    elif len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="pilsner-agent-logs-") as tmp:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(tmp))
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
