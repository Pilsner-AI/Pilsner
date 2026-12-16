#!/usr/bin/env python3
"""Owner ACP boolean options through real CLI and daemon, with a synthetic provider."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

OPTION = "fixture-owner-only-flag"


def provider(journal, behavior):
    def log(**fields):
        with journal.open("a", encoding="utf-8") as file:
            print(json.dumps(fields), file=file)

    def respond(req, result):
        print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": result}), flush=True)

    session = "fixture-" + os.environ["PILSNER_AGENT_ID"]
    options = [{"id": OPTION, "type": "boolean", "currentValue": False}]
    log(method="spawn", behavior=behavior)
    for line in sys.stdin:
        req = json.loads(line)
        params = req.get("params", {})
        method = req["method"]
        if method == "initialize":
            respond(req, {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}})
        elif method in ("session/new", "session/load"):
            assert params["cwd"] == os.getcwd() and params["mcpServers"] == []
            if method == "session/load":
                assert params["sessionId"] == session
            respond(req, {"sessionId": session, "configOptions": options})
        elif method == "session/set_config_option":
            assert params == {"sessionId": session, "configId": OPTION, "type": "boolean", "value": True}
            log(method=method, value=params["value"])
            options[0]["currentValue"] = "true" if behavior == "bad-ack" else True
            respond(req, {"configOptions": options})
        elif method == "session/prompt":
            assert options[0]["currentValue"] is True and params["sessionId"] == session
            log(method=method, text=params["prompt"][0]["text"])
            respond(req, {"stopReason": "end_turn"})
        else:
            raise AssertionError(req)


def exercise(binary, root):
    home, checkout = root / "home", root / "checkout"
    for directory in (home, checkout):
        directory.mkdir(mode=0o700)
    journal = root / "provider.jsonl"
    settings_file = home / "config.json"
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}

    def profile(behavior):
        return {"adapter": "acp", "command": sys.executable,
                "args": ["-B", str(Path(__file__).resolve()), "--provider", str(journal), behavior],
                "acpBooleanOptions": {OPTION: True}}

    settings = {
        "listen": "127.0.0.1:0",
        "providers": {"owner-acp": profile("ok"), "bad-ack": profile("bad-ack"),
                      **{name: {"disabled": True} for name in
                         ("claude", "codex", "copilot", "opencode", "pi", "omp")}},
    }
    settings_file.write_text(json.dumps(settings), encoding="utf-8")
    settings_file.chmod(0o600)

    def invoke(*args, flags=("--json",), fail=False):
        process = subprocess.run([binary, "--home", home, *flags, *args], cwd=checkout, env=env,
                                 capture_output=True, text=True, timeout=60)
        for text in (process.stdout, process.stderr):
            assert OPTION not in text, (args, text)
        if fail:
            assert process.returncode != 0 and process.stderr, (args, process)
            return process.stderr
        assert process.returncode == 0 and not process.stderr, (args, process)
        return json.loads(process.stdout)

    def rpc(action, **args):
        return invoke("rpc", action, json.dumps(args))

    def calls():
        return [json.loads(line) for line in journal.read_text().splitlines()] if journal.exists() else []

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        workspace = invoke("workspace", "create", checkout)["id"]
        assert not calls()
        snapshot = invoke("provider", "list")
        assert any(row["provider"] == "owner-acp" for row in snapshot["providers"])
        token = (home / "runtime/local-credential").read_text().strip()
        with Wire(endpoint["listen"], token, "acp-owner-fixture") as wire:
            wire.send("get_daemon_config_request", requestId="config")
            config = wire.receive("get_daemon_config_response", "config", timeout=15)
            assert OPTION not in json.dumps(config) and "acpBooleanOptions" not in json.dumps(config)

        invoke("rpc", "agent.run", json.dumps({"args": {
            "workspaceId": workspace, "provider": "owner-acp", "prompt": "Must not send",
            "acpBooleanOptions": {OPTION: False},
        }}), fail=True)
        invoke("rpc", "agent.create", json.dumps({
            "workspaceId": workspace, "provider": "owner-acp", "prompt": "Must not send",
            "providerOptions": {OPTION: False},
        }), fail=True)
        assert not calls()

        clean = invoke("run", "--workspace", workspace, "--provider", "owner-acp",
                       "Scoped launch", flags=("--format", "json"))
        assert clean["status"] == "completed"
        assert rpc("agent.get", id=clean["agentId"]).get("providerOptions", {}) == {}
        alternate = rpc("agent.create", workspaceId=workspace, provider="owner-acp",
                        prompt="Alternate launch", acpBooleanOptions={OPTION: False})
        assert invoke("wait", alternate["id"])["status"] == "idle"
        invoke("send", alternate["id"], "Follow-up")
        assert invoke("wait", alternate["id"])["status"] == "idle"

        rejected = invoke("run", "--workspace", workspace, "--provider", "bad-ack",
                          "Must not reach prompt", flags=("--format", "json"))
        assert rejected["status"] == "error"
        assert [entry["value"] for entry in calls() if entry["method"] == "session/set_config_option"] == [True] * 4
        assert [entry["text"] for entry in calls() if entry["method"] == "session/prompt"] == [
            "Scoped launch", "Alternate launch", "Follow-up",
        ]

    for bad in [
        {"adapter": "codex", "acpBooleanOptions": {}},
        {**profile("ok"), "acpBooleanOptions": {"option": "true"}},
        {**profile("ok"), "acpBooleanOptions": {" bad": True}},
        {**profile("ok"), "acpBooleanOptions": {str(i): True for i in range(17)}},
    ]:
        settings["providers"]["owner-acp"] = bad
        settings_file.write_text(json.dumps(settings), encoding="utf-8")
        process = subprocess.run([binary, "--home", home, "daemon", "run"], cwd=checkout, env=env,
                                 capture_output=True, text=True, timeout=60)
        assert process.returncode != 0 and "Check its configuration" in process.stderr, process
        assert OPTION not in process.stderr and not (home / "runtime/endpoint.json").exists()
    assert len([entry for entry in calls() if entry["method"] == "spawn"]) == 4
    print("PASS: owner-only ACP boolean options, safe snapshots, alternate dispatch and pre-prompt rejection")


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--provider":
        provider(Path(sys.argv[2]), sys.argv[3])
    elif len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="pilsner-acp-owner-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
