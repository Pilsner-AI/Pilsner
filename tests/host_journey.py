#!/usr/bin/env python3
"""Exercise the real CLI, WebSocket host, SQLite recovery, Git, PTY and synthetic provider."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

from cli_deadlines import cli_timeout

root = Path(__file__).resolve().parents[1]
binary = Path(sys.argv[1]).resolve()
fixture = root / "crates/providers/tests/provider_fixture.py"


def eventually(read, check):
    deadline = time.monotonic() + 10
    while True:
        value = read()
        if check(value):
            return value
        if time.monotonic() > deadline:
            raise TimeoutError(repr(value))
        time.sleep(.05)


with tempfile.TemporaryDirectory(prefix="pilsner-") as d:
    tmp = Path(d)
    home = tmp / "home"
    home.mkdir(mode=0o700)
    checkout = tmp / "Orchard"
    subprocess.run(["git", "init", "-q", "-b", "main", str(checkout)], check=True)
    (checkout / "fruit.txt").write_text("apples\n")
    probe = tmp / "models.py"
    probe.write_text("""import os, sys
assert sys.argv[1:] == ["models"]
assert os.getcwd().endswith("Orchard")
assert os.environ["SCOPE"] == "fixture"
print("local/fixture-model")
""")
    config = {
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": sys.executable, "args": [str(fixture), "codex"],
                      "modes": [{"id": "focus", "label": "Focus"}]},
            "orchard": {"adapter":"opencode", "command":sys.executable,
                        "args":[str(probe)], "env":{"SCOPE":"fixture"}, "probe":True},
            "approvals": {"adapter":"codex", "command":sys.executable,
                          "args":[str(fixture.with_name("permissions_fixture.py")), "codex"],
                          "env":{"PILSNER_PERMISSION_FIXTURE":"allow"}},
        }
    }
    (home / "config.json").write_text(json.dumps(config))
    env = {k:v for k,v in os.environ.items() if k in {"PATH", "SYSTEMROOT", "TMPDIR", "LANG"}}
    env["HOME"] = str(tmp)

    def run(*args, fail=False):
        result = subprocess.run([binary, "--home", home, "--json", *args], env=env,
                                capture_output=True, text=True, timeout=cli_timeout(args, 20))
        if fail:
            assert result.returncode != 0, args
            return result.stderr
        assert result.returncode == 0, (args, result.stderr)
        return json.loads(result.stdout)

    live = None
    try:
        live = run("daemon", "start")
        assert run("daemon", "status") == live
        assert run("daemon", "start") == live
        stats = run("daemon", "diagnostics")
        assert stats["process"]["pid"] == live["pid"]
        assert stats["storage"]["schemaVersion"] >= stats["storage"]["minimumReader"] > 0
        assert stats["storage"]["databaseBytes"] > 0 and stats["storage"]["walBytes"] >= 0
        assert stats["terminalWorker"] == {"state": "absent"}
        record = home / "runtime/worker.json"
        assert not record.exists()
        record.write_text("invalid-worker-descriptor")
        assert run("daemon", "diagnostics")["terminalWorker"] == {"state": "unavailable"}
        assert record.read_text() == "invalid-worker-descriptor"
        record.unlink()
        ws = run("--key", "create-1", "workspace", "create", str(checkout))
        assert run("--key", "create-1", "workspace", "create", str(checkout)) == ws
        def catalog(action, *providers):
            data = run("provider", action, "--workspace", ws["id"], *providers)
            assert data["cwd"] == str(checkout)
            return next(entry for entry in data["providers"] if entry["provider"] == "orchard")
        assert catalog("list")["status"] == "loading"
        assert catalog("refresh", "orchard")["models"][0]["id"] == "local/fixture-model"
        probe.write_text("raise SystemExit(7)")
        fallback = catalog("refresh", "orchard")
        assert fallback["error"] and fallback["models"][0]["id"] == "local/fixture-model"
        (home / "config.json").write_text(json.dumps({"providers":{"invalid":{"adapter":"unknown"}}}))
        run("daemon", "reload", fail=True)
        assert catalog("list")["models"] == fallback["models"]
        (home / "config.json").write_text(json.dumps(config))
        assert run("daemon", "reload")["reloaded"]
        assert catalog("list")["status"] == "loading"
        assert "fruit.txt" in str(run("exec", ws["id"], "git.status"))
        assert "operation key" in run("--key","create-1","workspace","create",str(checkout),"--name","Changed",fail=True)
        agent = run("--key", "turn-1", "run", "--workspace", ws["id"], "--mode", "focus", "hello")
        assert agent["status"] == "idle" and agent["sessionId"] == "synthetic-thread", agent
        assert run("--key", "turn-1", "run", "--workspace", ws["id"], "--mode", "focus", "hello")["id"] == agent["id"]
        assert len([e for e in run("logs", agent["id"]) if e["kind"] == "user_message"]) == 1
        assert len(run("ls")) == 1
        decision_agent = run("run", "--workspace", ws["id"], "--no-wait", "--provider", "approvals", "ask")["id"]
        request = eventually(lambda: run("permission","list",decision_agent),bool)[0]
        waiting = run("daemon", "diagnostics")
        assert waiting["runtime"]["pendingPermissions"] == 1
        assert "echo fixture" not in json.dumps(waiting)
        assert "allow_once" in request["choices"]
        run("permission","resolve",agent["id"],request["id"],"allow-once",fail=True)
        assert run("permission","resolve",decision_agent,request["id"],"allow-once")["resolved"]
        run("permission","resolve",decision_agent,request["id"],"allow-once",fail=True)
        assert run("wait",decision_agent)["status"]=="idle"
        assert run("daemon", "diagnostics")["runtime"]["pendingPermissions"] == 0
        assert run("permission","list",decision_agent)==[]
        assert "echo fixture" not in str(run("logs",decision_agent))
        term = run("terminal","create","--cwd",str(checkout),"--program","/bin/sh")
        run("terminal","input",term["id"],"echo $((619 * 4))","--enter")
        eventually(lambda: run("terminal","capture",term["id"]), lambda v: "2476" in v["text"])
        previous = live
        live = run("daemon", "restart")
        assert live["pid"] != previous["pid"] and live["serverId"] == previous["serverId"]
        assert run("agent", "inspect", agent["id"])["modeId"] == "focus"
        assert run("permission","list",decision_agent)==[]
        run("permission","resolve",decision_agent,request["id"],"allow-once",fail=True)
        assert "2476" in run("terminal","capture",term["id"])["text"]
        pty = run("daemon", "diagnostics")["terminalWorker"]
        assert pty["state"] == "connected" and pty["runningTerminals"] == 1
        assert pty["runningScripts"] == pty["runningServices"] == 0
        run("terminal","close",term["id"])
        run("send",agent["id"],"again")
        assert run("wait",agent["id"])["status"] == "idle"
        history=run("logs",agent["id"])
        assert [e["data"]["text"] for e in history if e["kind"]=="text_delta"] == ["hello","again"], history
        def companion(name, *args, request=None):
            return subprocess.run([binary.with_name("pilsner-" + name), "--home", home, "--cli", binary, *args],
                                  input=request, env=env, capture_output=True, text=True, timeout=20, check=True).stdout
        messages = [
            {"id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}},
            {"method":"notifications/initialized"},
            {"id":2,"method":"tools/call","params":{"name":"list_workspaces","arguments":{}}}
        ]
        batch = "".join(json.dumps({"jsonrpc":"2.0",**msg})+"\n" for msg in messages)
        replies = [json.loads(line) for line in companion("mcp",request=batch).splitlines()]
        assert [reply["id"] for reply in replies]==[1,2]
        assert ws["id"] in json.dumps(replies[-1]["result"])
        job=json.loads(companion("automation","cron","--expression","0 5 * * *","--name","Manual fixture",
                                 "--prompt","review","--agent",agent["id"],"--paused"))
        assert not job["enabled"]
        assert json.loads(companion("automation","run-once",job["id"]))["status"]=="accepted"
        run("wait",agent["id"])
        assert any(e["data"].get("text")=="review" for e in run("logs",agent["id"]) if e["kind"]=="text_delta")
        print("PASS: CLI, authenticated daemon, receipt replay, Git, PTY reattach, resumed provider, MCP and manual schedule dispatch")
    finally:
        if live is not None:
            run("daemon","stop")
            eventually(lambda: (home/"runtime/endpoint.json").exists(), lambda v:not v)
        record = home/"runtime/worker.json"
        if record.exists():
            pid = json.loads(record.read_text())["pid"]
            proc=Path("/proc")/str(pid)/"cmdline"
            if proc.exists() and os.fsencode(record) in proc.read_bytes().split(b"\0"):
                os.kill(pid,signal.SIGTERM)
