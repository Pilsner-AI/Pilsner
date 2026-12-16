#!/usr/bin/env python3
"""Exercise grant-bound Hub delivery through the real connector, CLI and daemon."""
import json
import os
from pathlib import Path
import secrets
import selectors
import subprocess
import sys
import tempfile
import urllib.request
import uuid

from mcp_fixture import FixtureHost

binary = Path(sys.argv[1]).resolve()
hub = binary.with_name("pilsner-hub")
connector = binary.with_name("pilsner-hub-connector")
provider = Path(__file__).resolve().parents[1] / "crates/providers/tests/provider_fixture.py"


def request(origin, path, auth, body):
    req = urllib.request.Request(
        origin + path, data=json.dumps(body).encode(),
        headers={"Authorization": "Bearer " + auth, "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=20) as response:
        payload = response.read()
        return json.loads(payload) if payload else None


with tempfile.TemporaryDirectory(prefix="pilsner-hub-binding-") as temp:
    root = Path(temp).resolve()
    home, cwd = root / "host", root / "test project"
    home.mkdir(mode=0o700)
    cwd.mkdir()
    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": temp, "LANG": "C.UTF-8"}
    provider_trace = root / "codex.jsonl"
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"codex": {
            "command": sys.executable, "args": ["-B", str(provider), "codex"],
            "modes": [{"id": "review", "label": "Review", "args": []}],
            "env": {"CODEX_CONTROLS_LOG": str(provider_trace)},
        }},
    }))

    def cli(*args):
        return json.loads(subprocess.check_output(
            [binary, "--home", home, "--json", *args], env=env, cwd=cwd, timeout=45,
        ))

    with FixtureHost(binary, home, env) as host:
        host.start()
        workspace = cli("workspace", "create", cwd)["id"]
        grants = root / "grants.json"
        grants.write_text(json.dumps({"version": 1, "projects": [{
            "organization": "demo", "projectSlug": "atlas",
            "environments": {"local": {
                "daemon": "worker", "workspaceId": workspace,
                "cwd": str(cwd), "providers": ["codex"],
            }},
        }]}))
        bootstrap = secrets.token_hex(32)
        server = subprocess.Popen(
            [hub, "--database", root / "hub.db", "--bind", "127.0.0.1:0", "--project-grants", grants],
            env={**env, "PILSNER_HUB_BOOTSTRAP_TOKEN": bootstrap},
            stderr=subprocess.PIPE, text=True, cwd=root,
        )
        try:
            with selectors.DefaultSelector() as ready:
                ready.register(server.stderr, selectors.EVENT_READ)
                assert ready.select(timeout=60), "Hub did not start"
                message = server.stderr.readline().strip()
            assert message.startswith("Pilsner Hub listening on 127.0.0.1:"), message
            origin = "http://" + message.split()[-1]
            request(origin, "/v1/organizations", bootstrap, {"id": "demo", "title": "Demo"})
            key = request(origin, "/v1/organizations/demo/keys", bootstrap,
                          {"scopes": ["configure", "dispatch", "projects:read"]})["token"]
            dispatch_only = request(origin, "/v1/organizations/demo/keys", bootstrap,
                                    {"scopes": ["dispatch"]})["token"]
            enrollment = request(origin, "/v1/organizations/demo/keys", bootstrap,
                                 {"scopes": ["daemons:enroll"]})["token"]

            def hub_cli(*args, settings=None, expected_success=True):
                result = subprocess.run(
                    [binary, "--home", home, "--json", "hub", *args],
                    env={**env, **(settings if settings is not None else {
                        "PILSNER_HUB_URL": origin, "PILSNER_HUB_API_KEY": key,
                    })},
                    cwd=cwd, timeout=45, capture_output=True, text=True,
                )
                for credential in (key, dispatch_only, bootstrap, enrollment):
                    assert credential not in result.stdout and credential not in result.stderr
                assert (result.returncode == 0) == expected_success, result.stderr
                if expected_success:
                    return json.loads(result.stdout)
                assert result.stderr.strip() or result.stdout.strip(), "Missing CLI failure diagnostic"

            enroll = {"PILSNER_HUB_API_KEY": enrollment}
            connect = ("connect", origin, "--name", "worker")
            for invalid in [
                ("--allow-workspace", workspace),
                ("--permission", "hub.execute"),
                ("--permission", "hub.execute", "--allow-workspace", workspace, "--allow-workspace", workspace),
            ]:
                hub_cli(*connect, *invalid, settings=enroll, expected_success=False)
            worker, = hub_cli(*connect, "--permission", "hub.execute", "--allow-workspace", workspace,
                              settings=enroll)
            assert worker["permissions"] == "hub.execute" and worker["workspaces"] == [workspace]
            assert worker["lastSeenMs"] is None

            def poll(*allows):
                subprocess.run(
                    [connector, "--saved", "--once",
                     "--state", root / "connector", "--pilsner", binary, "--pilsner-home", home,
                     "--allow-workspace", workspace, "--allow-provider", "codex", *allows],
                    env=env, cwd=root,
                    timeout=75, check=True,
                )

            config = {"name": "atlas", "agents": {"dev": {
                          "provider": "codex", "model": "fixture-model",
                          "mode": "review", "thinkingOptionId": "high",
                      }},
                      "environments": {"local": {"kind": "daemon", "daemon": "worker", "cwd": str(cwd)}}}
            workflow = {"name": "check", "on": "manual.run", "steps": [{
                "id": "build", "environment": "local", "agent": "dev",
                "prompt": "Review the project binding", "max_runtime": "2m", "idle_timeout": "1m",
            }]}
            bundle = {"files": [{"path": ".paseo/hub.yml", "content": json.dumps(config)},
                                {"path": ".paseo/workflows/check.yml", "content": json.dumps(workflow)}]}
            for entry in bundle["files"]:
                target = cwd / entry["path"]
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(entry["content"], encoding="utf-8")

            host.stop()
            assert not host.endpoint.exists()
            listing = hub_cli("projects")
            assert listing["origin"] == origin
            assert len(listing["projects"]) == 1
            listed = listing["projects"][0]
            assert listed["slug"] == "atlas" and listed["name"]
            uuid.UUID(listed["id"])
            assert hub_cli("projects", "--hub", origin, "--api-key", key, settings={}) == listing

            hub_cli("deploy", "--project", "atlas", "--hub", origin, "--api-key", dispatch_only,
                    settings={}, expected_success=False)
            dry_run = hub_cli("deploy", "--project", "atlas", "--dry-run")
            assert dry_run == {"origin": origin, "workflows": 1, "projectSlug": "atlas", "valid": True}
            deployed = hub_cli("deploy", "--project", "atlas")
            assert deployed.pop("origin") == origin
            assert deployed.pop("workflows") == 1
            installed = deployed
            assert installed["version"] == 1 and installed["active"] is True
            assert installed["projectSlug"] == "atlas"
            uuid.UUID(installed["versionId"])
            assert request(origin, "/api/v1/configurations/install", key,
                           {**bundle, "projectSlug": "atlas"}) == installed

            standalone = cwd / ".paseo/triggers/standalone.yml"
            standalone.parent.mkdir()
            standalone.write_text(
                "name: standalone\non:\n  manual.run: {}\ninputs:\n"
                "  stage: {type: string, required: true, choices: [test, prod]}\n"
                "  count: {type: number, default: 1}\n  dry: {type: boolean, default: false}\nrun:\n"
                f"  target: {{ workspace: {workspace} }}\n"
                "  agent: { provider: codex }\n"
                "  prompt: '${{paseo.inputs.stage}}|${{paseo.inputs.count}}|${{paseo.inputs.dry}}|${{paseo.prompt}}'\n"
                "  max_runtime: 2m\n"
                "  idle_timeout: 1m\n",
                encoding="utf-8",
            )
            legacy = hub_cli("deploy", "--hub", origin, "--api-key", key, settings={})
            assert isinstance(legacy, list) and len(legacy) == 1
            assert legacy[0]["origin"] == origin
            assert Path(legacy[0]["path"]).as_posix().endswith(".paseo/triggers/standalone.yml")
            assert not host.endpoint.exists()
            host.start()

            poll()
            assert hub_cli("status", settings={})[0]["lastSeenMs"] is not None
            job = {"projectSlug": "atlas", "trigger": "check", "deliveryKey": "one",
                   "expectedVersionId": installed["versionId"], "input": None, "actor": "fixture"}
            run_args = ("run", "check", "--project", "atlas", "--actor", "fixture", "--delivery-key",
                        "one", "--expected-version-id", installed["versionId"])
            submitted = hub_cli(*run_args)
            assert submitted.pop("origin") == origin
            first = submitted
            assert first["workflowStatus"] == "running"
            assert request(origin, "/api/v1/manual-runs", key, job) == first
            poll("--allow-mode", "codex=review", "--allow-thinking", "codex=high")
            host.restart()
            assert request(origin, "/api/v1/configurations/install", key,
                           {**bundle, "projectSlug": "atlas"}) == installed
            replay = hub_cli(*run_args, "--hub", origin, "--api-key", key, settings={})
            assert replay == {"origin": origin, **first, "workflowStatus": "succeeded"}
            poll()
            journal = root / "connector" / (first["triggerRunId"] + ".json")
            agent = json.loads(journal.read_text())["agent_id"]
            selected = cli("agent", "inspect", agent)
            assert selected["model"] == "fixture-model"
            assert selected["modeId"] == "review" and selected["thinkingOptionId"] == "high"
            entries = cli("logs", agent, "--after", "0")
            assert [row["data"]["text"] for row in entries if row["kind"] == "user_message"] == [
                "Review the project binding"
            ]
            assert sum(row["kind"] == "completed" for row in entries) == 1
            prompt_path = cwd / "review.txt"
            prompt_path.write_text("Review both steps\n", encoding="utf-8")
            typed = ("run", "standalone", "-i", "stage=test", "--input", "count=2.5",
                     "-i", "dry=true", "--prompt-file", str(prompt_path), "--delivery-key", "typed")
            hub_cli("run", "standalone", "-i", "stage=unknown", expected_success=False)
            hub_cli("run", "standalone", "-i", "stage=prod", "-i", "stage=test", expected_success=False)
            hub_cli("run", "standalone", "-i", "stage=test", "-i", "counnt=5",
                    "--delivery-key", "typed", expected_success=False)
            accepted = hub_cli(*typed)
            poll()
            completed = hub_cli(*typed)
            assert completed == {**accepted, "workflowStatus": "succeeded"}
            second_journal = root / "connector" / (accepted["triggerRunId"] + ".json")
            second_agent = json.loads(second_journal.read_text())["agent_id"]
            events = cli("logs", second_agent, "--after", "0")
            assert [row["data"]["text"] for row in events if row["kind"] == "user_message"] == [
                "test|2.5|true|stage=test count=2.5 dry=true Review both steps"
            ]
            controls = standalone.with_name("review-controls.yml")
            review_prompt = "Review with explicit mode and thinking"
            controls.write_text(
                "name: review-controls\non:\n  manual.run: {}\nrun:\n"
                f"  target: {{ workspace: {workspace} }}\n"
                "  agent: { provider: codex, mode: review, thinkingOptionId: high }\n"
                f"  prompt: {review_prompt}\n"
                "  max_runtime: 2m\n",
                encoding="utf-8",
            )
            deployed_rules = {row["name"]: row for row in hub_cli("deploy")}
            assert deployed_rules["standalone"] == legacy[0]
            rule = deployed_rules["review-controls"]
            assert rule["active"] and Path(rule["path"]) == controls.relative_to(cwd)
            review = ("run", "review-controls", "--expected-version-id", rule["revisionId"])

            def agent_ids():
                return {row["id"] for row in cli("agent", "list")}

            initial_agents = agent_ids()
            initial_trace = provider_trace.read_bytes()
            allow_mode = ("--allow-mode", "codex=review")
            allow_thinking = ("--allow-thinking", "codex=high")
            for delivery, allows in [
                ("neither-control", ()),
                ("only-mode", allow_mode),
                ("only-thinking", allow_thinking),
            ]:
                denied = (*review, "--delivery-key", delivery)
                receipt = hub_cli(*denied)
                assert receipt["workflowStatus"] == "running"
                poll(*allows)
                assert hub_cli(*denied) == {**receipt, "workflowStatus": "failed"}
                assert agent_ids() == initial_agents, f"{delivery} created an agent"
                assert provider_trace.read_bytes() == initial_trace, f"{delivery} started the provider"

            allowed = (*review, "--delivery-key", "both-controls")
            receipt = hub_cli(*allowed)
            assert receipt["workflowStatus"] == "running"
            poll(*allow_mode, *allow_thinking)
            host.restart()
            assert hub_cli(*allowed) == {**receipt, "workflowStatus": "succeeded"}
            poll(*allow_mode, *allow_thinking)

            new_agents = agent_ids() - initial_agents
            assert len(new_agents) == 1
            review_agent, = new_agents
            persisted = cli("agent", "inspect", review_agent)
            assert persisted["workspaceId"] == workspace and persisted["provider"] == "codex"
            assert persisted["modeId"] == "review" and persisted["thinkingOptionId"] == "high"
            logs = cli("logs", review_agent, "--after", "0")
            assert [row["data"]["text"] for row in logs if row["kind"] == "user_message"] == [review_prompt]
            assert sum(row["kind"] == "completed" for row in logs) == 1
            trace = provider_trace.read_bytes()
            assert trace.startswith(initial_trace)
            frames = [json.loads(line) for line in trace[len(initial_trace):].splitlines()]
            turn, = [frame["params"] for frame in frames if frame["method"] == "turn/start"]
            assert turn["input"][0]["text"] == review_prompt and turn["effort"] == "high"

            assert hub_cli("disconnect", settings={})[0]["state"] == "disconnected"
            print("PASS: Hub project and standalone delivery, scoped denial, provider controls, and replay")
        finally:
            if server.poll() is None:
                server.terminate()
                try:
                    server.wait(timeout=20)
                except subprocess.TimeoutExpired:
                    server.kill()
                    server.wait(timeout=10)
