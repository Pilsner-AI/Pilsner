#!/usr/bin/env python3
"""Verify Goose models and Hermes approval modes through the real CLI and daemon."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost

GOOSE = "fixture-goose"
HERMES = "fixture-hermes"
NO_PROBE = "fixture-no-probe"
ROUTER_MODEL = "anthropic/claude/synthetic"
MODEL = f"openrouter/{ROUTER_MODEL}"
PRIVATE = "synthetic-private-selection-detail"
REPLAY = "fixture transcript replay"
UNSCOPED = "fixture unscoped chunk"
FOREIGN = "fixture foreign chunk"


def peer(alias, dialect, root):
    agent = os.environ.get("PILSNER_AGENT_ID")
    session = f"acp-{agent or alias}"
    selected_provider, selected_model, selected_mode = "goose", "native-model", "ask"
    behavior = (root / "behavior").read_text(encoding="utf-8")
    legacy = behavior == "legacy"

    def log(method, **fields):
        with (root / "journal").open("a", encoding="utf-8") as file:
            print(json.dumps({"alias": alias, "agent": agent, "method": method, **fields}), file=file)

    def emit(**fields):
        print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

    def reply(request, result):
        emit(id=request["id"], result=result)

    def chunk(text, **scope):
        emit(method="session/update", params={**scope, "update": {
            "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text},
        }})

    def selector(key, current, choices):
        return {"id": key, "type": "select", "currentValue": current,
                "options": [{"value": choice, "name": choice} for choice in choices]}

    def options():
        if dialect == "goose":
            models = ["native-model"] if selected_provider == "goose" else ["router-default", ROUTER_MODEL]
            return [
                selector("provider", selected_provider, ["goose", "openrouter"]),
                selector("model", selected_model, models),
            ]
        return [] if legacy else [
            {**selector("edit_approval_policy", selected_mode,
                        ["ask", "workspace_session", "session"]), "category": "mode"},
        ]

    log("spawn")
    for line in sys.stdin:
        request = json.loads(line)
        method, params = request["method"], request.get("params", {})
        if method == "initialize":
            reply(request, {"protocolVersion": 1, "agentCapabilities": {
                "loadSession": True, "sessionCapabilities": {"close": {}},
            }})
        elif method in ("session/new", "session/load"):
            assert params["cwd"] == os.getcwd() and params["mcpServers"] == []
            if method == "session/load":
                assert params["sessionId"] == session
                chunk(REPLAY, sessionId=session)
                emit(id=4, result={"stopReason": "end_turn"})
            log(method, session=session)
            result = {"sessionId": session, "configOptions": options()}
            if dialect == "goose":
                result["models"] = {"currentModelId": "native-model",
                                    "availableModels": [{"modelId": "native-model", "name": "Native"}]}
            elif legacy:
                result["modes"] = {"currentModeId": "default", "availableModes": [
                    {"id": "default", "name": "Default"}, {"id": "accept_edits", "name": "Accept Edits"},
                ]}
            reply(request, result)
        elif method == "_goose/unstable/providers/list":
            assert dialect == "goose" and params == {"providerIds": []}
            log(method)
            reply(request, {"entries": [
                {"providerId": "openrouter", "providerName": "Router", "configured": True,
                 "models": [{"id": ROUTER_MODEL, "name": "Synthetic routed model"}]},
                {"providerId": "ignored", "providerName": "Ignored", "configured": False,
                 "models": [{"id": "unconfigured", "name": "Unconfigured"}]},
            ]})
        elif method == "_goose/unstable/config/read":
            assert dialect == "goose" and agent is None
            log(method, key=params["key"])
            reply(request, {"value": {"GOOSE_PROVIDER": "openrouter", "GOOSE_MODEL": ROUTER_MODEL}[params["key"]]})
        elif method == "session/set_config_option":
            assert agent and params["sessionId"] == session
            key, value = params["configId"], params["value"]
            log(method, key=key, value=value)
            if key == "provider":
                assert dialect == "goose" and value == "openrouter" and selected_provider == "goose"
                if behavior == "rejected":
                    emit(id=request["id"], error={"code": -32602, "message": PRIVATE})
                    continue
                if behavior != "mismatched":
                    selected_provider, selected_model = value, "router-default"
            elif key == "model":
                assert selected_provider == "openrouter" and value == ROUTER_MODEL
                selected_model = value
            else:
                assert dialect == "hermes" and not legacy and key == "edit_approval_policy"
                assert value == "workspace_session"
                selected_mode = value
            reply(request, {"configOptions": options()})
        elif method == "session/set_mode":
            assert dialect == "hermes" and legacy and agent and params["sessionId"] == session
            assert params["modeId"] == "accept_edits"
            selected_mode = params["modeId"]
            log(method, value=selected_mode)
            reply(request, {})
        elif method == "session/prompt":
            assert agent and params["sessionId"] == session
            log(method, text=params["prompt"][0]["text"])
            if dialect == "goose":
                assert (selected_provider, selected_model) == ("openrouter", ROUTER_MODEL)
            else:
                assert selected_mode == ("accept_edits" if legacy else "workspace_session")
            if dialect == "goose":
                chunk(UNSCOPED)
                chunk(FOREIGN, sessionId="another-session")
            chunk(f"{dialect} answered {params['prompt'][0]['text']}", sessionId=session)
            reply(request, {"stopReason": "end_turn"})
        elif method == "session/close":
            assert params["sessionId"] == session
            reply(request, {})
        else:
            raise AssertionError(method)


def exercise(binary, root):
    home, checkout = root / "home", root / "checkout"
    for directory in (home, checkout):
        directory.mkdir(mode=0o700)
    behavior = root / "behavior"
    behavior.write_text("success", encoding="utf-8")
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1", "TOKIO_WORKER_THREADS": "2"}
    profiles = {name: {"disabled": True}
                for name in ("codex", "claude", "copilot", "omp", "opencode", "pi")}
    for alias, dialect, probe in ((GOOSE, "goose", True), (HERMES, "hermes", True), (NO_PROBE, "goose", False)):
        profiles[alias] = {"adapter": dialect, "probe": probe, "command": sys.executable, "args": [
            "-B", str(Path(__file__).resolve()), "--peer", alias, dialect, str(root),
        ]}
    config = home / "config.json"
    config.write_text(json.dumps({"listen": "127.0.0.1:0", "providers": profiles}), encoding="utf-8")
    config.chmod(0o600)

    def cli(*args):
        out = subprocess.run([binary, "--home", home, "--json", *args], env=env, cwd=checkout,
                             capture_output=True, text=True, timeout=60)
        assert PRIVATE not in out.stdout + out.stderr, args
        assert out.returncode == 0 and not out.stderr, (args, out)
        return json.loads(out.stdout)

    def journal(agent=None):
        path = root / "journal"
        return [row for line in path.read_text(encoding="utf-8").splitlines()
                if (row := json.loads(line))["agent"] == agent] if path.exists() else []

    def check_goose(rows, first_method, prompt):
        relevant = [row for row in rows if row["method"] != "spawn"]
        assert [row["method"] for row in relevant] == [
            first_method, "_goose/unstable/providers/list", "session/set_config_option",
            "session/set_config_option", "session/prompt",
        ], relevant
        assert [(row["key"], row["value"]) for row in relevant[2:4]] == [
            ("provider", "openrouter"), ("model", ROUTER_MODEL),
        ]
        assert relevant[-1]["text"] == prompt

    with FixtureHost(binary, home, env) as daemon:
        before = daemon.start()
        wid = cli("workspace", "create", checkout)["id"]
        found = cli("provider", "refresh", "--workspace", wid, GOOSE, HERMES)
        by_id = {row["provider"]: row for row in found["providers"]}
        goose = by_id[GOOSE]
        assert goose["status"] == "ready" and not goose.get("error"), goose
        model, = goose["models"]
        assert model["id"] == MODEL and model["isDefault"], model
        hermes = by_id[HERMES]
        assert hermes["defaultModeId"] == "ask", hermes
        assert [row["id"] for row in hermes["modes"]] == ["ask", "workspace_session", "session"]
        assert not any(row["alias"] == NO_PROBE for row in journal())
        assert {row["key"] for row in journal() if row["method"] == "_goose/unstable/config/read"} == {
            "GOOSE_PROVIDER", "GOOSE_MODEL",
        }

        opts = ("--workspace", wid, "--provider", GOOSE, "--model", MODEL)
        created = cli("run", *opts, "first")
        aid = created["id"]
        assert created["status"] == "idle" and created["sessionId"], created
        first = journal(aid)
        check_goose(first, "session/new", "first")
        assert daemon.restart()["serverId"] == before["serverId"]
        cli("send", aid, "resumed")
        resumed = cli("wait", aid, "--timeout", "30s")
        assert resumed["status"] == "idle" and resumed["sessionId"] == created["sessionId"], resumed
        check_goose(journal(aid)[len(first):], "session/load", "resumed")
        history = json.dumps(cli("logs", aid, "--filter", "text"))
        assert "goose answered first" in history and "goose answered resumed" in history, history
        assert all(marker not in history for marker in (REPLAY, UNSCOPED, FOREIGN)), history

        for failure, diagnostic in [
            ("rejected", "Provider rejected Goose provider selection"),
            ("mismatched", "Provider did not apply Goose provider selection"),
        ]:
            behavior.write_text(failure, encoding="utf-8")
            failed = cli("run", "--no-wait", *opts, "must not submit")
            failed_id = failed["id"]
            assert cli("wait", failed_id, "--timeout", "30s")["status"] == "error"
            rows = journal(failed_id)
            assert [row["method"] for row in rows] == [
                "spawn", "session/new", "_goose/unstable/providers/list", "session/set_config_option",
            ], rows
            assert rows[-1]["key"] == "provider"
            assert diagnostic in json.dumps(cli("logs", failed_id))

        for state, change, selected in [
            ("success", "session/set_config_option", "workspace_session"),
            ("legacy", "session/set_mode", "accept_edits"),
        ]:
            behavior.write_text(state, encoding="utf-8")
            opened = cli("run", "--workspace", wid, "--provider", HERMES, "--mode", "accept_edits", state)
            assert opened["status"] == "idle", opened
            rows = journal(opened["id"])
            assert [row["method"] for row in rows] == ["spawn", "session/new", change, "session/prompt"], rows
            assert rows[2]["value"] == selected
            if state == "success":
                assert rows[2]["key"] == "edit_approval_policy"
    assert PRIVATE not in daemon.log.read_text(encoding="utf-8")
    print("PASS: Goose model discovery, selection and restart; Hermes policy and native fallback")


if __name__ == "__main__":
    if len(sys.argv) == 5 and sys.argv[1] == "--peer":
        peer(sys.argv[2], sys.argv[3], Path(sys.argv[4]))
    elif len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="pilsner-acp-models-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
