#!/usr/bin/env python3
"""Exercise pinned wire attachment, session MCP, and recording-state contracts."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost


def acp():
    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        if method == "initialize":
            result = {"protocolVersion": 1, "agentCapabilities": {"loadSession": True,
                "mcpCapabilities": {"http": True, "sse": True},
            }}
        elif method in ("session/new", "session/load"):
            assert request["params"]["cwd"] == os.getcwd()
            servers = {entry["name"]: entry for entry in request["params"]["mcpServers"]}
            assert servers == {
                "stdio-fixture": {"name": "stdio-fixture", "command": "/bin/false",
                                  "args": ["fixture-argument"], "env": [{"name": "MARKER", "value": "stdio"}]},
                "http-fixture": {"name": "http-fixture", "type": "http", "url": "http://127.0.0.1:9/mcp",
                                 "headers": [{"name": "X-Fixture", "value": "http"}]},
                "sse-fixture": {"name": "sse-fixture", "type": "sse", "url": "http://127.0.0.1:9/events",
                                "headers": [{"name": "X-Fixture", "value": "sse"}]},
            }, servers
            result = {"sessionId": "wire-residual-session"}
        elif method == "session/prompt":
            prompt = "\n".join(item["text"] for item in request["params"]["prompt"] if item["type"] == "text")
            if prompt.startswith("wire text attachment\n\nqualify attachments"):
                for text in ("wire text attachment", "GitHub PR #6: Legacy PR", "GitHub Issue #7: Legacy issue",
                             "GitLab MR !8: Forge change", "GitHub Issue #9: Default forge issue",
                             "Paseo review attachment (uncommitted)", "fixture-review.txt:new:3",
                             "review context", "fixture diff line"):
                    assert text in prompt, (text, prompt)
            elif prompt == "qualify timeline error":
                print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "error": {
                    "code": -32603, "message": "Synthetic provider prompt failure",
                }}), flush=True)
                continue
            else:
                assert prompt == "qualify MCP transport", prompt
            update = {"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": "wire-residual-session", "update": {"sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "provider received wire fixture"}},
            }}
            print(json.dumps(update), flush=True)
            result = {"stopReason": "end_turn"}
        else:
            raise AssertionError(method)
        print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)


def exercise(binary, sdk):
    node = shutil.which("node")
    assert node, "Pinned wire qualification requires Node"
    with tempfile.TemporaryDirectory(prefix="wire-residual-") as temp:
        root = Path(temp).resolve()
        home, cwd = root / "home", root / "checkout"
        home.mkdir(mode=0o700)
        cwd.mkdir()
        providers = {name: {"disabled": True, "probe": False}
                     for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")}
        providers["wire-acp"] = {"adapter": "acp", "probe": False, "command": sys.executable,
                                 "args": ["-B", str(Path(__file__).resolve()), "--acp"]}
        options_peer = Path(__file__).resolve().parents[1] / "apps/workspace/scripts/test-support/options-provider.py"
        providers["codex"] = {"probe": True, "command": sys.executable, "args": ["-B", str(options_peer), str(root)]}
        (home / "config.json").write_text(json.dumps({
            "listen": "127.0.0.1:0", "providers": providers,
        }))
        env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
               "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}
        with FixtureHost(binary, home, env) as daemon:
            listen = daemon.start()["listen"]
            token = (home / "runtime/local-credential").read_text().strip()
            subprocess.run([node, Path(__file__).with_name("wire_residual_codec.mjs"),
                            *sdk, listen, cwd], env=env | {"WIRE_FIXTURE_CREDENTIAL": token},
                           cwd=root, check=True, timeout=180)


if __name__ == "__main__":
    if sys.argv[1:] == ["--acp"]:
        acp()
    else:
        assert len(sys.argv) == 5, "Usage: wire_residual_journey.py PILSNER DEPS OLD NEW"
        exercise(Path(sys.argv[1]).resolve(strict=True), sys.argv[2:])
