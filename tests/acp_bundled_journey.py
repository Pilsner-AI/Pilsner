#!/usr/bin/env python3
"""Exercise configured ACP dialects through an isolated CLI, daemon and browser wire."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

HOPLITE = "fixture-workbench"
OPTED_OUT = "fixture-no-probe"
ANTIGRAVITY = "fixture-sky"
PRIVATE = "synthetic-private-executor-detail"
RUN_ID = "opaque-fixture-run"
QUOTED = 'The guide quotes "agent executor error: example" as a diagnostic.\n'


def eventually(read, predicate, timeout=15):
    end = time.monotonic() + timeout
    while True:
        result = read()
        if predicate(result):
            return result
        assert time.monotonic() < end, result
        time.sleep(0.05)


def provider(alias, kind, journal, released):
    cwd = os.getcwd()
    agent = os.environ.get("PILSNER_AGENT_ID")
    session = f"native-{agent or 'catalog'}"

    def log(method, **fields):
        with journal.open("a", encoding="utf-8") as output:
            print(json.dumps({"alias": alias, "method": method, "cwd": cwd,
                              "agent": agent, **fields}), file=output)

    def send(**fields):
        print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

    def reply(request, result):
        send(id=request["id"], result=result)

    def update(**fields):
        send(method="session/update", params={"sessionId": session, "update": fields})

    def chunk(text):
        update(sessionUpdate="agent_message_chunk", content={"type": "text", "text": text})

    def phase(phase, label):
        send(method="_hoplite/run_phase", params={
            "sessionId": session, "runId": RUN_ID, "phase": phase, "label": label,
            "privateMetadata": PRIVATE,
        })

    def options(model):
        selectors = [{
            "id": "model", "type": "select", "category": "model", "currentValue": model,
            "options": [{"value": key, "name": label} for key, label in (
                ("neon", "Neon"), ("carbon", "Carbon"), ("orchestrator", "Orchestrator"),
            )],
        }]
        if model != "orchestrator":
            default, levels = ("high", ["low", "high"]) if model == "neon" else ("medium", ["medium"])
            selectors.append({"id": "thought_level", "type": "select", "category": "thought_level",
                              "currentValue": default,
                              "options": [{"value": value, "name": value} for value in levels]})
        return selectors

    log("spawn")
    model = "neon"
    for line in sys.stdin:
        request = json.loads(line)
        method, params = request["method"], request.get("params", {})
        if method == "initialize":
            reply(request, {"protocolVersion": 1, "agentCapabilities": {
                "sessionCapabilities": {"close": {}},
            }})
        elif method == "session/new":
            assert params["cwd"] == cwd and params["mcpServers"] == [], params
            log(method)
            update(sessionUpdate="available_commands_update", availableCommands=[])
            if kind == "hoplite":
                reply(request, {"sessionId": session, "models": {
                    "currentModelId": "workspace-model",
                    "availableModels": [{"modelId": "workspace-model", "name": "Workspace Model"}],
                }})
            else:
                reply(request, {"sessionId": session, "configOptions": options(model)})
            if agent is None:
                time.sleep(0.1)
                names = ["workspace-help"] if kind == "hoplite" else ["compact", "fixture-skill"]
                update(sessionUpdate="available_commands_update",
                       availableCommands=[{"name": name} for name in names])
        elif method == "session/set_config_option":
            assert kind == "antigravity" and params["sessionId"] == session, params
            assert params["configId"] == "model" and params["value"] in (
                "neon", "carbon", "orchestrator",
            ), params
            model = params["value"]
            log(method, model=model)
            reply(request, {"configOptions": options(model)})
        elif method == "session/prompt":
            assert agent and params["sessionId"] == session, params
            text = params["prompt"][0]["text"]
            log(method, model=model, text=text)
            if kind == "hoplite":
                phase("provisioning", "Preparing fixture checkout")
                eventually(released.exists, bool, timeout=30)
                phase(None, None)
                chunk("Hoplite finished.")
            elif text == "Emit an executor failure":
                for part in ("Partial answer", "\n\u26a0 agent ", "executor error: ", PRIVATE + "\n"):
                    chunk(part)
            elif text == "Quote the diagnostic":
                assert model == "carbon", model
                chunk(QUOTED)
            else:
                raise AssertionError(text)
            reply(request, {"stopReason": "end_turn"})
        elif method == "session/close":
            assert params["sessionId"] == session, params
            log(method)
            reply(request, {})
        else:
            raise AssertionError(method)


def exercise(binary, root):
    home, project_only, checkout = (root / name for name in ("home", "project-only", "checkout"))
    for directory in (home, project_only, checkout):
        directory.mkdir(mode=0o700)
    journal, release = root / "provider.jsonl", root / "allow-finish"
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}

    def profile(alias, adapter, probe):
        return {"adapter": adapter, "command": sys.executable, "probe": probe,
                "args": ["-B", str(Path(__file__).resolve()), "--provider", alias, adapter,
                         str(journal), str(release)]}

    profiles = {name: {"disabled": True}
                for name in ("claude", "codex", "copilot", "opencode", "pi", "omp")}
    profiles.update({HOPLITE: profile(HOPLITE, "hoplite", True),
                     OPTED_OUT: profile(OPTED_OUT, "hoplite", False),
                     ANTIGRAVITY: profile(ANTIGRAVITY, "antigravity", True)})
    settings = home / "config.json"
    settings.write_text(json.dumps({"listen": "127.0.0.1:0", "providers": profiles}), encoding="utf-8")
    settings.chmod(0o600)

    def cli(*args, flags=("--json",)):
        out = subprocess.run([binary, "--home", home, *flags, *args], env=env, cwd=checkout,
                             capture_output=True, text=True, timeout=60)
        assert PRIVATE not in out.stdout + out.stderr, args
        assert out.returncode == 0 and not out.stderr, (args, out)
        return json.loads(out.stdout)

    def rpc(action, **args):
        return cli("rpc", action, json.dumps(args))

    def journal_rows():
        return [json.loads(row) for row in journal.read_text().splitlines()] if journal.exists() else []

    def assert_hoplite_scope(allow_checkout):
        rows = journal_rows()
        assert not any(row["alias"] == OPTED_OUT for row in rows), rows
        seen = {row["cwd"] for row in rows if row["alias"] == HOPLITE}
        assert seen == ({str(checkout)} if allow_checkout else set()), rows

    def check_models(models, key):
        rows = {row["id"]: row for row in models}
        assert set(rows) == {"neon", "carbon", "orchestrator"}, rows
        thinking = {name: ([option["id"] for option in model.get(key, [])]
                           if key == "thinkingOptions" else model.get(key, []),
                           model.get("defaultThinkingOptionId"))
                    for name, model in rows.items()}
        assert thinking == {"neon": (["low", "high"], "high"),
                            "carbon": (["medium"], "medium"),
                            "orchestrator": ([], None)}, thinking

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        cli("project", "create", project_only)
        workspace = cli("workspace", "create", checkout)["id"]
        before = {row["provider"]: row for row in cli("provider", "list")["providers"]}
        assert before[HOPLITE]["status"] == "unavailable" and not before[HOPLITE].get("fetchedAt"), before
        check_models(cli("provider", "models", ANTIGRAVITY, "--thinking"), "thinkingOptionIds")
        assert_hoplite_scope(False)
        token = (home / "runtime/local-credential").read_text().strip()
        with Wire(endpoint["listen"], token, "bundled-acp-browser", all_providers=True) as wire:
            count = 0

            def call(kind, response, **args):
                nonlocal count
                count += 1
                request = f"bundled-{count}"
                wire.send(kind, requestId=request, **args)
                result = wire.receive(response, request, timeout=15)
                assert PRIVATE not in json.dumps(result), kind
                return result

            def snapshot(**fields):
                result = call("get_providers_snapshot_request", "get_providers_snapshot_response", **fields)
                return {entry["provider"]: entry for entry in result["entries"]}

            def commands(alias, cwd):
                return call("list_commands_request", "list_commands_response", agentId="draft-fixture",
                            draftConfig={"provider": alias, "cwd": str(cwd)})

            for location in ({}, {"cwd": str(project_only)}):
                entry = snapshot(**location)[HOPLITE]
                assert entry["status"] == "unavailable" and not entry.get("fetchedAt"), entry
            refused = commands(HOPLITE, project_only)
            assert refused["error"] and not refused["commands"], refused
            assert_hoplite_scope(False)
            scoped = snapshot(cwd=str(checkout))
            assert scoped[HOPLITE]["status"] == "ready", scoped[HOPLITE]
            assert [m["id"] for m in scoped[HOPLITE]["models"]] == ["workspace-model"], scoped
            assert not scoped[OPTED_OUT].get("fetchedAt"), scoped[OPTED_OUT]
            check_models(scoped[ANTIGRAVITY]["models"], "thinkingOptions")
            workspace_commands = commands(HOPLITE, checkout)
            assert workspace_commands["error"] is None, workspace_commands
            assert [item["name"] for item in workspace_commands["commands"]] == ["workspace-help"]
            agy = commands(ANTIGRAVITY, checkout)
            assert agy["error"] is None, agy
            assert [(item["name"], item["kind"]) for item in agy["commands"]] == [
                ("compact", "command"), ("fixture-skill", "skill"),
            ]
            assert_hoplite_scope(True)
            print("PASS: Hoplite probes only an active workspace; Antigravity projects isolated models and skills")

            def timeline(agent):
                page = call("fetch_agent_timeline_request", "fetch_agent_timeline_response",
                            agentId=agent, projection="canonical", direction="tail", limit=50)
                assert page["error"] is None and page["projection"] == "canonical", page
                return [row["item"] for row in page["entries"]]

            def hoplite_items(agent):
                return [item for item in timeline(agent) if item["type"] == "tool_call"]

            agent = rpc("agent.create", workspaceId=workspace, provider=HOPLITE,
                        prompt="Exercise workspace phase")["id"]
            try:
                running = eventually(lambda: hoplite_items(agent), bool)
                assert len(running) == 1 and running[0]["status"] == "running", running
                assert running[0]["detail"]["label"] == "Preparing fixture checkout", running
            finally:
                release.touch()
            assert cli("wait", agent)["status"] == "idle"
            phases = hoplite_items(agent)
            assert [item["status"] for item in phases] == ["running", "completed"], phases
            assert {item["name"] for item in phases} == {"Hoplite workspace"}, phases
            assert phases[0]["callId"] and phases[0]["callId"] == phases[1]["callId"] == running[0]["callId"], phases
            assert phases[-1]["detail"]["label"] == "Workspace ready", phases

            failed = cli("run", "--workspace", workspace, "--provider", ANTIGRAVITY,
                         "Emit an executor failure", flags=("--format", "json"))
            assert failed["status"] == "error", failed
            good = cli("run", "--workspace", workspace, "--provider", ANTIGRAVITY,
                       "--model", "carbon", "Quote the diagnostic", flags=("--format", "json"))
            assert good["status"] == "completed", good
            items = timeline(good["agentId"])
            assert "".join(item["text"] for item in items if item["type"] == "assistant_message") == QUOTED, items
            assert not any(item["type"] == "error" for item in items), items
            raw = cli("logs", failed["agentId"])
            assert "Antigravity could not run the agent" in json.dumps(raw), raw
            assert "agent executor error:" not in json.dumps(raw), raw
            projected = cli("logs", failed["agentId"], "--filter", "errors", flags=("--format", "json"))
            assert "Antigravity could not run the agent" in json.dumps(projected), projected
            assert "agent executor error:" not in json.dumps(projected), projected
        assert_hoplite_scope(True)
    assert PRIVATE not in daemon.log.read_text()
    print("PASS: Hoplite canonical running/completed activity; Antigravity failure redaction and quoted prose")


if __name__ == "__main__":
    if len(sys.argv) == 6 and sys.argv[1] == "--provider":
        provider(sys.argv[2], sys.argv[3], Path(sys.argv[4]), Path(sys.argv[5]))
    elif len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="pilsner-acp-bundled-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
