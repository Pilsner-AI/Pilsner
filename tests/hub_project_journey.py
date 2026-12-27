#!/usr/bin/env python3
"""Exercise grant-bound Hub delivery through the real connector, CLI and daemon."""
import json
import os
from pathlib import Path
import re
import secrets
import selectors
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import uuid

from hub_init_journey import terminal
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
    routed_cwd = root / "routed checkout"
    home.mkdir(mode=0o700)
    cwd.mkdir()
    routed_cwd.mkdir()
    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": temp, "LANG": "C.UTF-8"}
    provider_trace = root / "codex.jsonl"
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {name: {
            "adapter": "codex",
            "command": sys.executable, "args": ["-B", str(provider), "codex"],
            "probe": True, "probeArgs": ["catalog"],
            "modes": [{"id": "review", "label": "Review", "args": []}],
            "env": {"CODEX_CONTROLS_LOG": str(provider_trace)},
        } for name in ("codex", "review-codex")},
    }))

    def cli(*args):
        return json.loads(subprocess.check_output(
            [binary, "--home", home, "--json", *args], env=env, cwd=cwd, timeout=45,
        ))

    with FixtureHost(binary, home, env) as host:
        host.start()
        workspace = cli("workspace", "create", cwd)["id"]
        routed_workspace = cli("workspace", "create", routed_cwd)["id"]
        grants = root / "grants.json"
        grants.write_text(json.dumps({"version": 1, "projects": [{
            "organization": "demo", "projectSlug": "atlas",
            "environments": {
                name: {"daemon": "worker", "workspaceId": target,
                       "cwd": str(path), "providers": [provider_id]}
                for name, target, path, provider_id in (
                    ("local", workspace, cwd, "codex"),
                    ("route-local", workspace, cwd, "codex"),
                    ("route-review", routed_workspace, routed_cwd, "review-codex"),
                )
            },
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

            def hub_cli(*args, settings=None, expected_success=True, expected_error=None, verify_project_inputs=None):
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
                    if verify_project_inputs is not None:
                        assert ("could not verify its named inputs" not in result.stderr) == verify_project_inputs
                    return json.loads(result.stdout)
                assert result.stderr.strip() or result.stdout.strip(), "Missing CLI failure diagnostic"
                if expected_error is not None:
                    assert json.loads(result.stderr)["error"]["code"] == expected_error

            enroll = {"PILSNER_HUB_API_KEY": enrollment}
            connect = ("connect", origin, "--name", "worker")
            for invalid in [
                ("--allow-workspace", workspace),
                ("--permission", "hub.execute"),
                ("--permission", "hub.execute", "--allow-workspace", workspace, "--allow-workspace", workspace),
            ]:
                hub_cli(*connect, *invalid, settings=enroll, expected_success=False)
            worker, = hub_cli(*connect, "--permission", "hub.execute", "--allow-workspace", workspace,
                              "--allow-workspace", routed_workspace,
                              settings=enroll)
            assert worker["permissions"] == "hub.execute"
            assert set(worker["workspaces"]) == {workspace, routed_workspace}
            assert worker["lastSeenMs"] is None

            def poll(*allows):
                subprocess.run(
                    [connector, "--saved", "--once",
                     "--state", root / "connector", "--pilsner", binary, "--pilsner-home", home,
                     "--allow-workspace", workspace, "--allow-workspace", routed_workspace,
                     "--allow-provider", "codex", *allows],
                    env=env, cwd=root,
                    timeout=75, check=True,
                )

            config = {"name": "atlas", "agents": {"dev": {
                          "provider": "codex", "model": "fixture-model",
                          "mode": "review", "thinkingOptionId": "high",
                      }, "reviewer": {
                          "provider": "codex", "model": "fixture-review-model",
                          "mode": "review", "thinkingOptionId": "high",
                      }},
                      "environments": {"local": {"kind": "daemon", "daemon": "worker", "cwd": str(cwd)}}}
            partial_name = "partials/example/guide.md"
            partial_path = f".paseo/workflows/{partial_name}"
            partial = cwd / partial_path
            input_line = (
                'stage=${{ paseo.inputs.stage }} count=${{ paseo.inputs.count }} dry=${{ paseo.inputs.dry }}'
            )
            original_guide = "  Guide: caf\u00e9.\r\nKeep these spaces.  \n" + input_line + "\n"
            edited_guide = "  Guide: revised locally.  \n" + input_line + "\n"
            intro, outro = "Summarize the fixture project", "End of guide."

            def summarize_prompt(guide, rendered_inputs):
                return f"{intro}\n{guide.replace(input_line, rendered_inputs)}\n{outro}"

            prompts = {
                "check": "Review the project binding",
                "summarize": summarize_prompt(original_guide, "stage=prod count=2 dry=false"),
            }
            prompts_in_yaml = {
                "check": prompts["check"],
                "summarize": [{"text": intro}, {"include": partial_name}, {"text": outro}],
            }
            workflows = {
                name: {"name": name, "on": "manual.run", "steps": [{
                    "id": step, "environment": "local", "agent": "dev",
                    "prompt": prompts_in_yaml[name], "max_runtime": "2m", "idle_timeout": "1m",
                }]}
                for name, step in [("check", "build"), ("summarize", "report")]
            }
            workflows["check"]["inputs"] = {
                "agent": {"type": "string", "default": "dev", "choices": ["dev", "reviewer"]},
            }
            workflows["check"]["steps"][0]["agent"] = "${{ paseo.inputs.agent }}"
            workflows["summarize"]["inputs"] = {
                "stage": {"type": "string", "required": True, "choices": ["test", "prod"]},
                "count": {"type": "number", "default": 2},
                "dry": {"type": "boolean", "default": False},
            }
            workflow_files = {name: f".paseo/workflows/{name}.yml" for name in workflows}
            bundle = {"files": [
                {"path": ".paseo/hub.yml", "content": json.dumps(config)},
                *({"path": workflow_files[name], "content": json.dumps(flow)}
                  for name, flow in workflows.items()),
            ]}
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
            deploy_project = ("deploy", "--project", "atlas")
            # The first successful install must still produce version 1.
            hub_cli(*deploy_project, "--dry-run", expected_success=False)
            hub_cli(*deploy_project, expected_success=False)
            partial.parent.mkdir(parents=True)
            partial.write_bytes(original_guide.encode("utf-8"))
            bundle["files"].append({"path": partial_path, "content": original_guide})
            unused = partial.with_name("unused.md")
            unused.write_text("This unrelated file is not in the bundle.", encoding="utf-8")
            dry_run = hub_cli(*deploy_project, "--dry-run")
            assert dry_run == {"origin": origin, "workflows": 2, "projectSlug": "atlas", "valid": True}
            deployed = hub_cli(*deploy_project)
            assert deployed["origin"] == origin and deployed["workflows"] == 2
            installed = {field: value for field, value in deployed.items() if field not in ("origin", "workflows")}
            assert installed["version"] == 1 and installed["active"] is True
            assert installed["projectSlug"] == "atlas"
            uuid.UUID(installed["versionId"])
            unused.write_text("Changing the unused guide must not create a revision.", encoding="utf-8")
            assert hub_cli(*deploy_project) == deployed
            assert request(origin, "/api/v1/configurations/install", key,
                           {**bundle, "projectSlug": "atlas"}) == installed

            # A bad second workflow must not activate an otherwise valid change to the first.
            check_file, summarize_file = (cwd / workflow_files[name] for name in workflows)
            check_source, summarize_source = (file.read_text(encoding="utf-8")
                                              for file in (check_file, summarize_file))
            check_file.write_text(check_source.replace(prompts["check"], "Uninstalled replacement"),
                                  encoding="utf-8")
            summarize_file.write_text(summarize_source.replace('"agent": "dev"', '"agent": "missing"'),
                                      encoding="utf-8")
            try:
                hub_cli(*deploy_project, "--dry-run", expected_success=False)
                hub_cli(*deploy_project, expected_success=False)
            finally:
                check_file.write_text(check_source, encoding="utf-8")
                summarize_file.write_text(summarize_source, encoding="utf-8")

            partial.write_bytes(edited_guide.encode("utf-8"))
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
            hub_cli("deploy", "--hub", origin, "--api-key", key, settings={},
                    expected_success=False, expected_error="HUB_VALIDATION_FAILED")
            host.start()
            cli("provider", "refresh", "--workspace", workspace)
            poll()
            host.stop()
            legacy = hub_cli("deploy", "--hub", origin, "--api-key", key, settings={})
            assert isinstance(legacy, list) and len(legacy) == 1
            assert legacy[0]["origin"] == origin
            assert Path(legacy[0]["path"]).as_posix().endswith(".paseo/triggers/standalone.yml")
            assert not host.endpoint.exists()
            host.start()

            poll()
            assert hub_cli("status", settings={})[0]["lastSeenMs"] is not None
            project_allows = ("--allow-mode", "codex=review", "--allow-thinking", "codex=high")

            def project_run(name, delivery, version, *inputs):
                return ("run", name, "--project", "atlas", "--actor", "fixture", "--delivery-key",
                        delivery, "--expected-version-id", version,
                        *(part for item in inputs for part in ("--input", item)))

            def project_delivery(name, delivery, version, *inputs):
                job = {"projectSlug": "atlas", "trigger": name, "deliveryKey": delivery,
                       "expectedVersionId": version, "input": " ".join(inputs) or None, "actor": "fixture"}
                run_args = project_run(name, delivery, version, *inputs)
                submitted = hub_cli(*run_args, verify_project_inputs=True)
                assert submitted.pop("origin") == origin
                assert submitted["workflowStatus"] == "running" and submitted["configuredTriggerName"] == name
                assert request(origin, "/api/v1/manual-runs", key, job) == submitted
                poll(*project_allows)
                return run_args, submitted

            def check_project_replay(run_args, receipt, prompt, model="fixture-model"):
                replay = hub_cli(*run_args, "--hub", origin, "--api-key", key, settings={},
                                 verify_project_inputs=True)
                assert replay == {"origin": origin, **receipt, "workflowStatus": "succeeded"}
                poll(*project_allows)
                journal = root / "connector" / (receipt["triggerRunId"] + ".json")
                agent = json.loads(journal.read_text())["agent_id"]
                selected = cli("agent", "inspect", agent)
                assert selected["model"] == model
                assert selected["modeId"] == "review" and selected["thinkingOptionId"] == "high"
                entries = cli("logs", agent, "--after", "0")
                assert [row["data"]["text"] for row in entries if row["kind"] == "user_message"] == [prompt]
                assert sum(row["kind"] == "completed" for row in entries) == 1
                return agent

            def provider_prompts():
                frames = [json.loads(line) for line in provider_trace.read_bytes().splitlines()]
                return [frame["params"]["input"][0]["text"] for frame in frames if frame["method"] == "turn/start"]

            def trace_bytes():
                return provider_trace.read_bytes() if provider_trace.exists() else b""

            before_invalid = trace_bytes()
            for delivery, inputs in [("missing-stage", ()), ("invalid-stage", ("stage=unknown",))]:
                hub_cli(*project_run("summarize", delivery, installed["versionId"], *inputs),
                        expected_success=False, expected_error="HUB_INVALID_INPUT")
            poll(*project_allows)
            assert cli("agent", "list") == []
            assert trace_bytes() == before_invalid

            trigger_prompt, stage_prompt = b"Trigger: ", b"stage: "
            interactive_args = ("run", "--project", "atlas", "--actor", "fixture", "--delivery-key", "two")

            def interactive_run(*answers, success=True):
                status, output = terminal(
                    [binary, "--home", home, "hub", *interactive_args], cwd,
                    {**env, "PILSNER_HUB_URL": origin, "PILSNER_HUB_API_KEY": key},
                    (key, dispatch_only, bootstrap, enrollment), time.monotonic() + 35, answers,
                )
                assert (status == 0) == success, "Unexpected interactive project run result"
                if not success:
                    assert b"Cancelled. Nothing was started." in output
                return output

            cancelled = interactive_run((trigger_prompt, b"q"), success=False)
            names = re.findall(rb"(?m)^  \d+\. ([a-z][a-z0-9-]*)\b", cancelled.split(trigger_prompt)[0])
            assert names == [b"check", b"standalone", b"summarize"], "Expected all triggers in name order"
            choose_summary = (trigger_prompt, str(names.index(b"summarize") + 1).encode("ascii"))
            cancelled = interactive_run(choose_summary, (stage_prompt, b"q"), success=False)
            assert b"1. test" in cancelled and b"2. prod" in cancelled
            poll(*project_allows)
            assert cli("agent", "list") == [] and trace_bytes() == before_invalid

            deliveries = {"check": project_delivery("check", "one", installed["versionId"], "agent=reviewer")}
            output = interactive_run(choose_summary, (stage_prompt, b"2"))
            assert b"could not verify its named inputs" not in output
            # Poll before replaying so the CLI flags cannot create the run under test.
            poll(*project_allows)
            replay_args = project_run("summarize", "two", installed["versionId"], "stage=prod")
            receipt = hub_cli(*replay_args, verify_project_inputs=True)
            assert hub_cli(*replay_args, "--hub", origin, "--api-key", dispatch_only,
                           settings={}, verify_project_inputs=False) == receipt
            assert receipt.pop("origin") == origin
            assert receipt["configuredTriggerName"] == "summarize" and receipt["workflowStatus"] == "succeeded"
            assert receipt["triggerRunId"].encode("ascii") in output
            deliveries["summarize"] = (replay_args, receipt)
            receipts = [receipt for _, receipt in deliveries.values()]
            for field in ("triggerRunId", "providerEventReceiptId"):
                assert len({receipt[field] for receipt in receipts}) == 2
            host.restart()
            agents = {
                name: check_project_replay(
                    run_args, receipt, prompts[name],
                    model="fixture-review-model" if name == "check" else "fixture-model",
                )
                for name, (run_args, receipt) in deliveries.items()
            }
            assert len(set(agents.values())) == 2
            assert {row["id"] for row in cli("agent", "list")} == set(agents.values())
            assert provider_prompts() == [prompts["check"], prompts["summarize"]]
            assert request(origin, "/api/v1/configurations/install", key,
                           {**bundle, "projectSlug": "atlas"}) == installed

            revised = hub_cli(*deploy_project)
            assert revised["origin"] == origin and revised["workflows"] == 2
            assert revised["projectSlug"] == "atlas" and revised["active"] and revised["version"] == 2
            assert revised["versionId"] != installed["versionId"]
            assert hub_cli(*deploy_project) == revised
            run_args, receipt = project_delivery(
                "summarize", "three", revised["versionId"], "stage=test", "count=4.5", "dry=true",
            )
            revised_prompt = summarize_prompt(edited_guide, "stage=test count=4.5 dry=true")
            new_agent = check_project_replay(run_args, receipt, revised_prompt)
            assert new_agent not in agents.values()
            assert check_project_replay(*deliveries["summarize"], prompts["summarize"]) == agents["summarize"]
            assert {row["id"] for row in cli("agent", "list")} == {*agents.values(), new_agent}
            assert provider_prompts() == [prompts["check"], prompts["summarize"], revised_prompt]
            prompt_path = cwd / "review.txt"
            prompt_path.write_text("Review both steps\n", encoding="utf-8")
            typed = ("run", "standalone", "-i", "stage=test", "--input", "count=2.5",
                     "-i", "dry=true", "--prompt-file", str(prompt_path), "--delivery-key", "typed")
            hub_cli("run", "standalone", "-i", "stage=unknown", expected_success=False)
            hub_cli("run", "standalone", "-i", "stage=prod", "-i", "stage=test", expected_success=False)
            hub_cli("run", "standalone", "-i", "stage=test", "-i", "counnt=5",
                    "--delivery-key", "typed", expected_success=False)
            accepted = hub_cli(*typed)
            # Restart deliberately discards the provider probe cache. A standalone
            # validated trigger cannot use the project grant as a substitute.
            cli("provider", "refresh", "--workspace", workspace)
            poll()
            completed = hub_cli(*typed)
            assert completed == {**accepted, "workflowStatus": "succeeded"}, completed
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
            cli("provider", "refresh", "--workspace", workspace)
            poll(*project_allows)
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
            allowed = (*review, "--delivery-key", "both-controls")
            receipt = hub_cli(*allowed)
            assert receipt["workflowStatus"] == "running"
            # A worker lacking either setting cannot take a lease, including on
            # retries. The same delivery is still available to an eligible worker.
            for delivery, allows in [
                ("neither-control", ()), ("only-mode", allow_mode), ("only-thinking", allow_thinking),
            ]:
                poll(*allows)
                assert hub_cli(*allowed) == receipt
                assert not (root / "connector" / (receipt["triggerRunId"] + ".json")).exists()
                assert agent_ids() == initial_agents, f"{delivery} created an agent"
                assert provider_trace.read_bytes() == initial_trace, f"{delivery} started the provider"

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

            config["environments"].update({
                "route-local": {"kind": "daemon", "daemon": "worker", "cwd": str(cwd)},
                "route-review": {"kind": "daemon", "daemon": "worker", "cwd": str(routed_cwd)},
            })
            config["agents"].update({
                "agent-local": {"provider": "codex", "model": "fixture-local-route"},
                "agent-review": {"provider": "review-codex", "model": "fixture-routed-model"},
            })
            (cwd / ".paseo/hub.yml").write_text(json.dumps(config), encoding="utf-8")
            flow = {
                "name": "routed", "on": "manual.run",
                "inputs": {"lane": {"type": "string", "required": True, "choices": ["local", "review"]}},
                "steps": [{
                    "id": "route", "environment": "route-${{ paseo.inputs.lane }}",
                    "agent": "agent-${{ paseo.inputs.lane }}",
                    "prompt": "Composed route: ${{ paseo.inputs.lane }}", "max_runtime": "2m",
                }],
            }
            (cwd / ".paseo/workflows/routed.yml").write_text(json.dumps(flow), encoding="utf-8")
            # Each environment grants just its matching provider. Cross pairs would fail deployment.
            assert hub_cli(*deploy_project, "--dry-run") == {
                "origin": origin, "workflows": 3, "projectSlug": "atlas", "valid": True,
            }
            routed = hub_cli(*deploy_project)
            assert routed["version"] == 3 and routed["workflows"] == 3
            assert hub_cli(*deploy_project) == routed
            version = routed["versionId"]

            before_route = trace_bytes()
            before_agents = agent_ids()
            route_grant = ("--allow-provider", "review-codex")
            for index, inputs in enumerate(((), ("lane=unknown",), ("lane=local", "lane=review"))):
                hub_cli(*project_run("routed", f"bad-composed-{index}", version, *inputs),
                        expected_success=False)
            bad = {"projectSlug": "atlas", "trigger": "routed", "deliveryKey": "direct-invalid",
                   "expectedVersionId": version, "input": {"lane": "agent-review"}, "actor": "fixture"}
            try:
                request(origin, "/api/v1/manual-runs", key, bad)
            except urllib.error.HTTPError as error:
                assert error.code == 400 and json.load(error)["code"] == "invalid_input"
            else:
                raise AssertionError("Hub accepted an undeclared composed route input")
            poll(*route_grant)
            assert trace_bytes() == before_route and agent_ids() == before_agents

            args = project_run("routed", "composed-review", version, "lane=review")
            admitted = hub_cli(*args, verify_project_inputs=True)
            assert admitted["workflowStatus"] == "running"
            poll(*route_grant)
            routed_agents = agent_ids() - before_agents
            routed_agent, = routed_agents
            result = cli("agent", "inspect", routed_agent)
            assert result["provider"] == "review-codex" and result["workspaceId"] == routed_workspace
            assert result["model"] == "fixture-routed-model"
            frames = [json.loads(line) for line in trace_bytes()[len(before_route):].splitlines()]
            native, = [frame["params"] for frame in frames if frame["method"] == "turn/start"]
            assert native["input"][0]["text"] == "Composed route: review"
            after_route = trace_bytes()

            host.restart()
            assert hub_cli(*args, verify_project_inputs=True) == {**admitted, "workflowStatus": "succeeded"}
            hub_cli(*project_run("routed", "composed-review", version, "lane=local"),
                    expected_success=False, expected_error="HUB_REQUEST_FAILED")
            poll(*route_grant)
            assert trace_bytes() == after_route and agent_ids() == before_agents | routed_agents

            assert hub_cli("disconnect", settings={})[0]["state"] == "disconnected"
            print("PASS: Hub project and standalone delivery, composed routing, scoped denial, provider controls, and replay")
        finally:
            if server.poll() is None:
                server.terminate()
                try:
                    server.wait(timeout=20)
                except subprocess.TimeoutExpired:
                    server.kill()
                    server.wait(timeout=10)
