#!/usr/bin/env python3
"""Import synthetic idle threads through both local interfaces without sending a turn."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


def provider(root):
    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        with (root / "calls").open("a") as output:
            print(method, file=output)
        if method == "initialized":
            continue
        if method == "initialize":
            result = {"userAgent": "codex/0.159.0"}
        else:
            assert method == "thread/read", method
            params = request["params"]
            thread = params["threadId"]
            description = {"id": thread, "cwd": os.getcwd(), "status": {"type": "idle"}}
            if thread == "wrong-directory":
                description["cwd"] = str(root / "other")
            if thread == "missing-directory":
                del description["cwd"]
            if params["includeTurns"]:
                if thread == "changed-directory":
                    description["cwd"] = str(root / "other")
                description["turns"] = [{
                    "id": "saved-" + thread,
                    "status": "inProgress" if thread == "unfinished" else "completed",
                    "items": [
                        {"type": "userMessage", "id": "user", "content": [{"type": "text", "text": "Find the bug"}]},
                        {"type": "reasoning", "id": "summary", "summary": ["Checked the index"], "content": []},
                        {"type": "agentMessage", "id": "assistant", "text": "An off-by-one in the index."},
                    ],
                }]
            result = {"thread": description}
        print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)


def run(binary, root):
    home = root / "home"
    checkout = root / "checkout"
    for folder in [home, checkout, root / "other"]:
        folder.mkdir(mode=0o700)
    config = {"listen": "127.0.0.1:0", "providers": {
        "codex": {"command": sys.executable, "probe": False,
                  "args": ["-B", str(Path(__file__).resolve()), "--provider", str(root)]},
        **{provider: {"disabled": True} for provider in ("claude", "pi", "omp", "copilot", "opencode")},
    }}
    (home / "config.json").write_text(json.dumps(config))
    env = {"HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "PATH": os.defpath, "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1"}

    def call(*args, success=True):
        reply = subprocess.run([binary, "--home", home, "--json", *args], cwd=checkout, env=env,
                               text=True, capture_output=True, timeout=60)
        assert (reply.returncode == 0) == success, (args, reply.returncode, reply.stderr)
        if success:
            return json.loads(reply.stdout)
        assert not reply.stdout and reply.stderr

    def attach(thread, key, **options):
        return call("--key", key, "agent", "import", thread, "--provider", "codex",
                    "--label", "task=review", **options)

    def calls():
        return (root / "calls").read_text().splitlines()

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        attach("no-workspace", "first", success=False)
        assert not (root / "calls").exists()
        wid = call("workspace", "create", checkout)["id"]
        for name in ["wrong-directory", "missing-directory", "changed-directory", "unfinished"]:
            attach(name, name, success=False)
        assert call("rpc", "agent.list", "{}") == []
        receipt = attach("native-one", "first")
        agent = receipt["agentId"]
        assert receipt["title"] == "Find the bug" and receipt["status"] == "created"
        assert receipt["cwd"] == str(checkout)
        card = call("rpc", "agent.get", json.dumps({"id": agent}))
        assert card["sessionId"] == "native-one" and card["labels"] == {"task": "review"}
        assert card["workspaceId"] == wid and card["status"] == "idle"
        before = calls()
        assert call("--key", "first", "import", "native-one", "--provider", "codex", "--label", "task=review") == receipt
        attach("different", "first", success=False)
        assert calls() == before
        attach("native-one", "duplicate", success=False)
        with Wire(endpoint["listen"], (home / "runtime/local-credential").read_text().strip(), "fixture-import") as wire:
            request = {"requestId": "second", "providerId": "codex", "providerHandleId": "native-two",
                       "cwd": str(checkout), "workspaceId": wid}
            wire.send("import_agent_request", **request)
            result = wire.receive("status", "second", timeout=25)
            assert result["status"] == "agent_resumed" and result["timelineSize"] == 3, result
            assert result["agent"]["id"] == result["agentId"] != agent
            assert result["agent"]["workspaceId"] == wid
            before = calls()
            wire.send("import_agent_request", **request)
            assert wire.receive("status", "second", timeout=25)["agentId"] == result["agentId"]
            wire.send("import_agent_request", **{**request, "requestId": "wrong", "workspaceId": "not-a-workspace"})
            failed = wire.receive("status", "wrong")
            assert failed["status"] == "agent_create_failed" and failed["errorCode"] == "AGENT_IMPORT_FAILED"
            assert "not-a-workspace" not in failed["error"] and str(checkout) not in failed["error"]
            assert calls() == before
            wire.send("import_agent_request", **{**request, "requestId": "bad-history",
                                               "providerHandleId": "wrong-directory"})
            refused = wire.receive("status", "bad-history", timeout=25)
            assert refused["status"] == "agent_create_failed" and refused["error"] == failed["error"]
            before = calls()
        config["providers"]["codex"] = {"disabled": True}
        (home / "config.json").write_text(json.dumps(config))
        host.restart()
        assert attach("native-one", "first") == receipt
        assert calls() == before
        assert len(call("rpc", "agent.list", "{}")) == 2
        rows = call("rpc", "agent.logs", json.dumps({"id": agent}))
        assert [row["data"]["text"] for row in rows if "text" in row["data"]] == [
            "Find the bug", "Checked the index", "An off-by-one in the index.",
        ]
        assert set(calls()) <= {"initialize", "initialized", "thread/read"}
        print("PASS: Codex import through CLI and graphical wire, workspace checks, replay after restart, no turn submitted")


if __name__ == "__main__":
    if sys.argv[1] == "--provider":
        provider(Path(sys.argv[2]))
    else:
        with tempfile.TemporaryDirectory(prefix="pilsner-import-") as temp:
            run(Path(sys.argv[1]).resolve(strict=True), Path(temp).resolve())
