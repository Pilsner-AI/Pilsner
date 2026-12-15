#!/usr/bin/env python3
"""Exercise scoped stop and archive against disposable agents and a synthetic provider."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost


def provider(root):
    agent = os.environ["PILSNER_AGENT_ID"]
    thread, turn = f"thread-{agent}", f"turn-{agent}"

    def emit(**fields):
        print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        if method == "initialized":
            continue
        if method == "initialize":
            result = {"userAgent": "pilsner-lifecycle-fixture"}
        elif method in ("thread/start", "thread/resume"):
            result = {"thread": {"id": thread}}
        elif method == "turn/start":
            with (root / f"{agent}.starts").open("a") as log:
                print("start", file=log)
            result = {"turn": {"id": turn}}
        elif method == "turn/interrupt":
            with (root / f"{agent}.interrupts").open("a") as log:
                print("interrupt", file=log)
            emit(id=request["id"], result={})
            emit(method="turn/completed", params={
                "threadId": thread, "turn": {"id": turn, "status": "interrupted"},
            })
            continue
        else:
            raise AssertionError(method)
        emit(id=request["id"], result=result)


def exercise(binary, root):
    home, checkout, separate = root / "home", root / "checkout", root / "separate"
    for directory in (home, checkout, separate):
        directory.mkdir(mode=0o700)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"codex": {"command": sys.executable, "probe": False,
                                "args": ["-B", str(Path(__file__).resolve()), "--provider", str(root)]}},
    }), encoding="utf-8")
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}

    def call(*args, scope=None, fail=False):
        result = subprocess.run([binary, "--home", home, *args], cwd=checkout,
                                env={**env, **(scope or {})}, capture_output=True,
                                text=True, timeout=30)
        if fail:
            assert result.returncode != 0 and not result.stdout, (args, result)
            return result.stderr
        assert result.returncode == 0 and not result.stderr, (args, result)
        return result.stdout

    def raw(*args, **kwargs):
        return json.loads(call("--json", *args, **kwargs))

    def view(*args, **kwargs):
        return json.loads(call("-o", "json", "agent", *args, **kwargs))

    def count(agent, suffix):
        path = root / f"{agent}.{suffix}"
        return len(path.read_text().splitlines()) if path.exists() else 0

    def wait_for(predicate):
        deadline = time.monotonic() + 20
        while not predicate():
            assert time.monotonic() < deadline, "synthetic provider did not reach the expected state"
            time.sleep(0.05)

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        work = raw("workspace", "create", checkout, "--name", "First")["id"]
        same = raw("workspace", "create", checkout, "--name", "Other at same path")["id"]
        away = raw("workspace", "create", separate, "--name", "Away")["id"]
        assert work != same

        def create(workspace, title, active=False):
            args = {"workspaceId": workspace, "provider": "codex", "title": title}
            if active:
                args["prompt"] = "Hold this active turn"
            ident = raw("rpc", "agent.create", json.dumps(args))["id"]
            if active:
                wait_for(lambda: count(ident, "starts") == 1)
            return ident

        idle = create(work, "Idle")
        peer = create(same, "Peer")
        assert raw("agent", "stop", idle) == {"stopped": False}
        assert view("stop", idle[:-6].upper()) == {"stoppedCount": 0, "agentIds": []}
        call("stop", "--all", idle, fail=True)
        assert "ambiguous" in call("agent", "stop", "agt_", fail=True)
        assert "ambiguous" in call("agent", "archive", "agt_", fail=True)

        scope = {"PILSNER_WORKSPACE_ID": work, "PILSNER_AGENT_SERVER_ID": endpoint["serverId"]}
        assert view("stop", "agt_", scope=scope) == {"stoppedCount": 0, "agentIds": []}
        assert "not found" in call("agent", "archive", peer, scope=scope, fail=True)
        assert "different host" in call("stop", idle, scope={**scope, "PILSNER_AGENT_SERVER_ID": "wrong"}, fail=True)
        assert "inherited workspace" in call("stop", idle, scope={**scope, "PILSNER_AGENT_ID": peer}, fail=True)
        assert not raw("agent", "inspect", peer)["archived"]

        closed = view("archive", idle[:-5], scope=scope)
        assert closed == {"agentId": idle, "status": "archived", "archivedAt": closed["archivedAt"]}
        assert closed["archivedAt"]
        assert "already archived" in call("agent", "archive", idle, fail=True)
        raw_archived = raw("agent", "archive", peer)
        assert set(raw_archived) == {"archived", "archivedAt"} and raw_archived["archived"]

        target = create(work, "Running", active=True)
        raw("send", target, "--active-turn-behavior", "queue", "Keep this queued")
        denied = call("agent", "archive", target[:-6], scope=scope, fail=True)
        assert "--force" in denied and count(target, "interrupts") == 0, denied
        assert not raw("queue", "list", target)[0]["held"]
        archived = view("archive", target[:-6], "--force", scope=scope)
        assert archived["agentId"] == target and archived["status"] == "archived"
        assert raw("agent", "inspect", target)["archived"]
        assert raw("agent", "restore", target)["archived"] is False
        assert raw("queue", "list", target)[0]["held"]
        assert count(target, "interrupts") == count(target, "starts") == 1

        active = create(work, "Scoped stop", active=True)
        outside = create(away, "Outside scope", active=True)
        raw("send", active, "--active-turn-behavior", "queue", "Queued before stop")
        result = view("stop", "--all", scope=scope)
        assert result == {"stoppedCount": 1, "agentIds": [active]}, result
        assert count(active, "interrupts") == 1 and count(outside, "interrupts") == 0
        assert raw("queue", "list", active)[0]["held"]
        assert call("stop", "--quiet", "--cwd", separate).strip() == outside
        assert count(outside, "interrupts") == 1
        assert view("stop", "--all") == {"stoppedCount": 0, "agentIds": []}
        assert count(active, "interrupts") == 1
        print("PASS: scoped stop and archive, raw and formatted receipts, force and queue holds, one native interrupt")


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--provider":
        assert sys.argv[3] == "app-server"
        provider(Path(sys.argv[2]))
    elif len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="pilsner-agent-lifecycle-") as tmp:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(tmp))
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
