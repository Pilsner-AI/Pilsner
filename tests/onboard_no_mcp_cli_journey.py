#!/usr/bin/env python3
"""Verify bundled MCP opt-out and explicit CLI thinking on synthetic Codex launches."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost


def exercise(binary, root):
    home, workspace = root / "home", root / "workspace"
    home.mkdir(mode=0o700)
    workspace.mkdir()
    fixture = Path(__file__).resolve().parents[1] / "crates/providers/tests/provider_fixture.py"
    trace = root / "provider.jsonl"
    config = home / "config.json"
    original = {
        "listen": "127.0.0.1:0",
        "trustedWorkspaces": [],
        "tools": {"enabled": True, "groups": {"schedules": False, "changeRequests": True}},
        "providers": {"codex": {"command": sys.executable, "args": ["-B", str(fixture), "codex"],
                                "env": {"CODEX_CONTROLS_LOG": str(trace)}, "probe": False}},
    }
    config.write_text(json.dumps(original))
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1"}

    def cli(*args, mode="--json", selected=home):
        result = subprocess.run([binary, "--home", selected, *mode.split(), *args],
                                env=env, cwd=root, text=True, capture_output=True, timeout=45)
        assert result.returncode == 0, (args, result.stderr)
        return json.loads(result.stdout)

    def rpc(method, params):
        return cli("rpc", method, json.dumps(params))

    def frames(method):
        if not trace.exists():
            return []
        return [frame["params"] for frame in map(json.loads, trace.read_text().splitlines())
                if frame["method"] == method]

    def run_explicit_mcp(wid, title):
        agent = rpc("agent.create", {"workspaceId": wid, "provider": "codex", "title": title,
                                     "mcpServers": {"custom": {"type": "http",
                                                               "url": "https://fixture.invalid/mcp"}}})
        existing = len(frames("turn/start"))
        rpc("agent.send", {"id": agent["id"], "prompt": title})
        deadline = time.monotonic() + 15
        while len(frames("turn/start")) == existing and time.monotonic() < deadline:
            time.sleep(0.05)
        assert len(frames("turn/start")) == existing + 1
        return frames("thread/start")[-1]["config"]["mcp_servers"]

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        wid = cli("workspace", "create", workspace)["id"]
        assert set(run_explicit_mcp(wid, "Both MCP sources")) == {"custom", "pilsner"}
        result = cli("onboard", "--no-mcp")
        assert result["action"] == "already_running" and result["pid"] == endpoint["pid"]
        expected = {**original, "tools": {**original["tools"], "enabled": False}}
        assert json.loads(config.read_text()) == expected
        assert run_explicit_mcp(wid, "Custom MCP only") == {
            "custom": {"url": "https://fixture.invalid/mcp", "http_headers": {}},
        }
        before = config.read_bytes()
        assert cli("onboard", "--no-mcp")["pid"] == endpoint["pid"]
        assert config.read_bytes() == before
        result = cli("agent", "run", "--workspace", wid, "--provider", "codex",
                     "--thinking", " high ", "Explicit thinking", mode="--format json")
        assert result["status"] == "completed", result
        assert frames("turn/start")[-1]["effort"] == "high"
        assert "config" not in frames("thread/start")[-1]

    fresh = root / "fresh"
    try:
        assert cli("onboard", "--no-mcp", selected=fresh)["action"] == "started"
        assert json.loads((fresh / "config.json").read_text()) == {
            "listen": "127.0.0.1:0", "tools": {"enabled": False},
        }
    finally:
        if (fresh / "runtime/endpoint.json").exists():
            cli("daemon", "stop", selected=fresh)
    print("PASS: --no-mcp updates live and fresh homes, preserves custom tools, and CLI thinking reaches Codex")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-onboard-no-mcp-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
