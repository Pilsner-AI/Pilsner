#!/usr/bin/env python3
"""Exercise Hub sequences, conditions, routes, and prompt expressions through real connectors."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import secrets
import selectors
import sqlite3
import subprocess
import sys
import tempfile
import urllib.request
from uuid import UUID

from mcp_fixture import FixtureHost


PROMPTS = ("Prepare the fixture for prod. Keep line one exactly.",
           "Review the fixture for prod. Use this prompt only.")
MODELS = ("fixture-prepare", "fixture-review")
SCHEMA = {"type": "object", "properties": {"repo": {"type": "string"}},
          "required": ["repo"], "additionalProperties": False}
ROUTE_SCHEMA = {
    **SCHEMA,
    "properties": {**SCHEMA["properties"], "agent": {"type": "string", "enum": ["prepare", "review"]}},
    "required": ["repo", "agent"],
}
PREPARE = "Choose the fixture repository for ${{ paseo.inputs.stage }}."
REVIEW = "Review the selected repository: ${{ steps.prepare.outputs.repo }}."
REPO = "fixtures/example-repository"
STAGE_IS_PROD = "paseo.inputs.stage == 'prod'"
VALUE_SCHEMA = {"type": "object", "properties": {"label": {"type": "string"}},
                "required": ["label"], "additionalProperties": False}
VALUE_PREPARE = "Produce the literal fixture label."
VALUE_OUTPUT = "first line\nsecond line: ${{ values.chained }}"
VALUE_OVERRIDE = "manual:${{values.chained}}"
COMPUTED_ROUTE_SCHEMA = {
    "type": "object", "properties": {"agent": {"type": "string", "enum": ["prepare", "review"]}},
    "required": ["agent"], "additionalProperties": False,
}
COMPUTED_PRODUCER = "Select the fixture agent for ${{ paseo.inputs.stage }}."
COMPUTED_CONSUMER = "Run with ${{ values.chosen }} for ${{ paseo.inputs.stage }}."
INLINE_PRODUCER = "Provide the label for the inline expression fixture."
INLINE_OUTPUT = "generated label"
INLINE_OVERRIDE = "literal:${{values.caption}}"
INLINE_CONSUMER = (
    "Selected: ${{ paseo.inputs.label ?? steps.producer.outputs.label }}\n"
    "Badge: ${{ (paseo.inputs.stage == 'override' && values.caption) || 'from-output' }}"
)

REF_SELECTOR = {"type": "string", "enum": ["prepare", "review"]}
REF_SELECTION = {
    "type": "object",
    "properties": {"agent": REF_SELECTOR, "repo": {"type": "string"}},
    "required": ["agent", "repo"], "additionalProperties": False,
}
REF_DIRECT = {
    "type": "object",
    "properties": {"selection": REF_SELECTION, "note": {"type": "string"}},
    "required": ["selection", "note"], "additionalProperties": False,
}
REF_SOURCE = {
    **REF_DIRECT,
    "properties": {**REF_DIRECT["properties"], "selection": {"$ref": "#/definitions/Selection"}},
    "definitions": {
        "Selection": {"$ref": "#/$defs/Selection~1~0v1"},
        "AgentAlias": {"$ref": "#/$defs/Agent"},
    },
    "$defs": {
        "Selection/~v1": {
            **REF_SELECTION,
            "properties": {**REF_SELECTION["properties"], "agent": {"$ref": "#/definitions/AgentAlias"}},
        },
        "Agent": REF_SELECTOR,
    },
}
REF_PRODUCER = "Resolve the referenced schema for ${{ paseo.inputs.stage }}."
REF_CONSUMER = "Review the referenced repository: ${{ steps.producer.outputs.selection.repo }}."
REF_NOTE = "private-referenced-schema-raw-output"
REF_BAD_AGENT = "private-referenced-schema-invalid-agent"
REF_BAD_REPO = "private-referenced-schema-invalid-nested-repository"
REF_OUTPUT = {
    "valid": {"selection": {"agent": "review", "repo": REPO}, "note": REF_NOTE},
    "nested": {"selection": {"agent": "review", "repo": {"private": REF_BAD_REPO}}, "note": REF_NOTE},
    "enum": {"selection": {"agent": REF_BAD_AGENT, "repo": REPO}, "note": REF_NOTE},
}


def condition(expression):
    return "${{ " + expression + " }}"


def request(origin, path, token, body=None):
    req = urllib.request.Request(
        origin + path, data=None if body is None else json.dumps(body).encode(),
        headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=20) as response:
        payload = response.read()
        return json.loads(payload) if payload else None


def configure(cwd, count, *, structured=False, conditional=False, routed=False,
              named_values=False, computed_route=False, inline_prompt=False, referenced=False):
    workflows = cwd / ".paseo/workflows"
    workflows.mkdir(parents=True, exist_ok=True)
    (cwd / ".paseo/hub.yml").write_text(json.dumps({
        "name": "atlas",
        "agents": {name: {"provider": "codex", "model": model}
                   for name, model in zip(("prepare", "review"), MODELS)},
        "environments": {"local": {"kind": "daemon", "daemon": "worker", "cwd": str(cwd)}},
    }), encoding="utf-8")
    steps = [
        {"id": "prepare", "environment": "local", "agent": "prepare",
         "prompt": "Prepare the fixture for ${{ paseo.inputs.stage }}. Keep line one exactly.",
         "max_runtime": "2m"},
        {"id": "review", "environment": "local", "agent": "review",
         "prompt": "Review the fixture for ${{ paseo.inputs.stage }}. Use this prompt only.",
         "max_runtime": "2m"},
    ][:count]
    if structured:
        steps[0].update(prompt=PREPARE, output={"schema": SCHEMA})
        steps[1]["prompt"] = REVIEW
    inputs = {"stage": {"type": "string", "required": True, "choices": ["test", "prod"]}}
    if conditional:
        steps[0]["if"] = condition(STAGE_IS_PROD)
        steps[1]["if"] = condition(f"{STAGE_IS_PROD} && steps.prepare.outputs.repo == '{REPO}'")
        steps.insert(1, {
            **steps[1], "id": "unselected",
            "if": condition(f"{STAGE_IS_PROD} && steps.prepare.outputs.repo == 'fixtures/not-selected'"),
            "prompt": "This unselected repository must never be reviewed.",
        })
    if routed:
        inputs["stage"]["choices"].extend(["alt", "skip"])
        steps[0].update(
            prompt=PREPARE, output={"schema": ROUTE_SCHEMA},
        )
        steps[0]["if"] = condition(f"{STAGE_IS_PROD} || paseo.inputs.stage == 'alt'")
        steps[1].update(agent=condition("steps.prepare.outputs.agent"), prompt=REVIEW)
        # "test" reaches routing without reading the skipped result in the condition.
        steps[1]["if"] = condition(
            "paseo.inputs.stage != 'skip' && "
            "(paseo.inputs.stage == 'test' || steps.prepare.outputs.agent != '')"
        )
    workflow = {"name": "sequence", "on": "manual.run", "inputs": inputs, "steps": steps}
    if named_values:
        workflow["inputs"] = {"value": {"type": "string"}}
        workflow["values"] = {
            "chosen": condition("paseo.inputs.value ?? steps.producer.outputs.label"),
            "chained": condition("values.chosen"),
        }
        steps[0].update(id="producer", prompt=VALUE_PREPARE, output={"schema": VALUE_SCHEMA},
                        **{"if": condition("paseo.inputs.value == null")})
        steps[1].update(id="review", prompt="Chosen: ${{ values.chosen }}\nChain: ${{ values.chained }}",
                        **{"if": condition("values.chained != 'skip'")})
    if computed_route:
        workflow["inputs"] = {
            "stage": {"type": "string", "required": True, "choices": ["select", "invalid", "missing"]},
            "agent": {"type": "string", "choices": ["prepare", "review"]},
        }
        workflow["values"] = {"chosen": condition("paseo.inputs.agent ?? steps.producer.outputs.agent")}
        steps[0].update(id="producer", prompt=COMPUTED_PRODUCER,
                        output={"schema": COMPUTED_ROUTE_SCHEMA},
                        **{"if": condition("paseo.inputs.agent == null && paseo.inputs.stage != 'missing'")})
        steps[1].update(agent=condition("values.chosen"), prompt=COMPUTED_CONSUMER)
    if inline_prompt:
        workflow["inputs"] = {
            "stage": {"type": "string", "required": True, "choices": ["produce", "override", "missing"]},
            "label": {"type": "string"},
        }
        workflow["values"] = {"caption": condition("paseo.inputs.label ?? 'unused'")}
        steps[0].update(id="producer", prompt=INLINE_PRODUCER, output={"schema": VALUE_SCHEMA},
                        **{"if": condition("paseo.inputs.stage == 'produce'")})
        steps[1]["prompt"] = INLINE_CONSUMER
    if referenced:
        inputs["stage"]["choices"] = list(REF_OUTPUT)
        steps[0].update(id="producer", prompt=REF_PRODUCER, output={"schema": REF_SOURCE})
        steps[1].update(agent=condition("steps.producer.outputs.selection.agent"), prompt=REF_CONSUMER)
    (workflows / "sequence.yml").write_text(json.dumps(workflow), encoding="utf-8")


def exercise(binary, root, *, finish_execution_mcp=False):
    hub = binary.with_name("pilsner-hub")
    connector = binary.with_name("pilsner-hub-connector")
    provider = Path(__file__).resolve().parents[1] / "crates/providers/tests/provider_fixture.py"
    home, cwd, state = root / "host", root / "project", root / "connector"
    home.mkdir(mode=0o700)
    cwd.mkdir()
    state.mkdir(mode=0o700)
    trace = root / "provider.jsonl"
    prepared = "Choose the fixture repository for prod."
    malformed = "Choose the fixture repository for test."
    reviewed = f"Review the selected repository: {REPO}."
    # The daemon preserves the original timeline prompt, but also sends the
    # schema as a text instruction for adapters without native schema support.
    def schema_turn(prompt, schema):
        return prompt + "\n\nReturn only JSON matching this schema:\n" + json.dumps(
            schema, sort_keys=True, separators=(",", ":"),
        )

    prepared_turn, malformed_turn = (schema_turn(prompt, SCHEMA) for prompt in (prepared, malformed))
    value_producer_turn = schema_turn(VALUE_PREPARE, VALUE_SCHEMA)
    inline_producer_turn = schema_turn(INLINE_PRODUCER, VALUE_SCHEMA)
    computed_turns = {
        stage: schema_turn(COMPUTED_PRODUCER.replace(condition("paseo.inputs.stage"), stage),
                           COMPUTED_ROUTE_SCHEMA)
        for stage in ("select", "invalid")
    }
    routed_turns = {
        stage: schema_turn(PREPARE.replace(condition("paseo.inputs.stage"), stage), ROUTE_SCHEMA)
        for stage in ("prod", "alt")
    }
    ref_prompts = {
        stage: REF_PRODUCER.replace(condition("paseo.inputs.stage"), stage) for stage in REF_OUTPUT
    }
    ref_turns = {stage: schema_turn(prompt, REF_DIRECT) for stage, prompt in ref_prompts.items()}
    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {"command": sys.executable, "args": ["-B", str(provider), "codex"],
                      "probe": False, "env": {
                          "CODEX_CONTROLS_LOG": str(trace),
                          "CODEX_STRUCTURED_FIXTURE": json.dumps({
                              prepared_turn: json.dumps({"repo": REPO}),
                              malformed_turn: "This fixture does not return JSON.",
                              routed_turns["prod"]: json.dumps({"repo": REPO, "agent": "review"}),
                              routed_turns["alt"]: json.dumps({"repo": REPO, "agent": "prepare"}),
                              value_producer_turn: json.dumps({"label": VALUE_OUTPUT}),
                              inline_producer_turn: json.dumps({"label": INLINE_OUTPUT}),
                              computed_turns["select"]: json.dumps({"agent": "review"}),
                              computed_turns["invalid"]: json.dumps({"agent": "outside"}),
                              **{ref_turns[stage]: json.dumps(output) for stage, output in REF_OUTPUT.items()},
                          }),
                      }},
        },
    }))
    configure(cwd, 1)

    def cli(*args, extra=None, context="CLI command", fail=False):
        result = subprocess.run(
            [binary, "--home", home, "--json", *args], env={**env, **(extra or {})},
            cwd=cwd, timeout=45, capture_output=True, text=True,
        )
        if fail:
            assert result.returncode != 0, f"{context} unexpectedly succeeded: {result.stdout.strip()}"
            return result.stderr
        assert result.returncode == 0, f"{context} failed: {result.stderr.strip()}"
        return json.loads(result.stdout)

    def turns():
        if not trace.exists():
            return []
        frames = [json.loads(line) for line in trace.read_text().splitlines()]
        return [frame["params"] for frame in frames if frame["method"] == "turn/start"]

    def delivered():
        return [turn["input"][0]["text"] for turn in turns()]

    def journals():
        found = {}
        for file in state.glob("*.json"):
            journal = json.loads(file.read_text())
            job_id = str(UUID(file.stem))
            assert journal["run_id"] == job_id and journal["workspace"] == workspace, journal
            assert journal["agent_id"] and journal["reuse"] is False, journal
            found[job_id] = journal
        return found

    def verify_agent(journal, prompt, model):
        agent = journal["agent_id"]
        record = cli("agent", "inspect", agent)
        assert record["workspaceId"] == workspace and record["provider"] == "codex"
        assert record["model"] == model, record
        rows = cli("logs", agent, "--after", "0")
        assert [row["data"]["text"] for row in rows if row["kind"] == "user_message"] == [prompt]
        assert sum(row["kind"] == "completed" for row in rows) == 1
        return agent

    def start_hub(bind, bootstrap, grants):
        return subprocess.Popen(
            [hub, "--database", root / "hub.db", "--bind", bind, "--project-grants", grants],
            env={**env, "PILSNER_HUB_BOOTSTRAP_TOKEN": bootstrap},
            stderr=subprocess.PIPE, text=True, cwd=root,
        )

    def hub_address(server):
        with selectors.DefaultSelector() as ready:
            ready.register(server.stderr, selectors.EVENT_READ)
            assert ready.select(timeout=60), "Hub did not start"
            ready_line = server.stderr.readline().strip()
        assert ready_line.startswith("Pilsner Hub listening on 127.0.0.1:"), ready_line
        return ready_line.split()[-1]

    def stop_hub(server):
        if server.poll() is None:
            server.terminate()
            try:
                server.wait(timeout=20)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait(timeout=10)
        server.stderr.close()

    with FixtureHost(binary, home, env) as host:
        host.start()
        workspace = cli("workspace", "create", cwd)["id"]
        grants = root / "grants.json"
        grants.write_text(json.dumps({"version": 1, "projects": [{
            "organization": "demo", "projectSlug": "atlas",
            "environments": {"local": {"daemon": "worker", "workspaceId": workspace,
                                       "cwd": str(cwd), "providers": ["codex"]}},
        }]}))
        bootstrap = secrets.token_hex(32)
        server = start_hub("127.0.0.1:0", bootstrap, grants)
        try:
            address = hub_address(server)
            origin = "http://" + address
            request(origin, "/v1/organizations", bootstrap, {"id": "demo", "title": "Demo"})
            keys = "/v1/organizations/demo/keys"
            key = request(origin, keys, bootstrap, {
                "scopes": ["configure", "dispatch", "projects:read", "activity"],
            })["token"]
            enrollment = request(origin, keys, bootstrap, {"scopes": ["daemons:enroll"]})["token"]
            worker, = cli("hub", "connect", origin, "--name", "worker", "--permission", "hub.execute",
                          "--allow-workspace", workspace, extra={"PILSNER_HUB_API_KEY": enrollment})
            assert worker["permissions"] == "hub.execute" and worker["workspaces"] == [workspace], worker
            config_env = {"PILSNER_HUB_URL": origin, "PILSNER_HUB_API_KEY": key}
            deploy_args = ("hub", "deploy", "--project", "atlas")
            valid = {"origin": origin, "workflows": 1, "projectSlug": "atlas", "valid": True}
            assert cli(*deploy_args, "--dry-run", extra=config_env, context="single-step control") == valid
            configure(cwd, 2)
            assert cli(*deploy_args, "--dry-run", extra=config_env, context="two-step deploy validation") == valid
            deployed = cli(*deploy_args, extra=config_env, context="two-step deploy")
            assert deployed["active"] and deployed["version"] == 1 and deployed["workflows"] == 1, deployed
            version = deployed["versionId"]
            run_args = ("hub", "run", "sequence", "--project", "atlas", "--actor", "fixture",
                        "--delivery-key", "sequence-once", "--expected-version-id", version,
                        "--input", "stage=prod")

            def poll():
                flags = ["--finish-execution-mcp"] if finish_execution_mcp else []
                subprocess.run(
                    [connector, "--saved", "--once", "--state", state, "--pilsner", binary,
                     "--pilsner-home", home, "--allow-workspace", workspace,
                     "--allow-provider", "codex", *flags],
                    env=env, cwd=root, timeout=75, check=True,
                )

            def verify_finish_audit(successful, rejected, agents):
                with sqlite3.connect((root / "hub.db").as_uri() + "?mode=ro", uri=True) as db:
                    audit = dict(db.execute(
                        "SELECT subject, count(*) FROM audit "
                        "WHERE org=? AND action=? GROUP BY subject",
                        ("demo", "finish_execution"),
                    ))
                    verifiers = dict(db.execute(
                        "SELECT job_id, execution_verifier FROM project_run_steps "
                        "WHERE execution_verifier IS NOT NULL"
                    ))
                assert audit == dict.fromkeys(successful, 1), "incorrect completion audit counts"
                assert set(successful) <= verifiers.keys(), "successful jobs did not negotiate the tool"
                assert rejected.isdisjoint(audit), "malformed output committed a completion"

                # Compare candidate secrets with stored verifiers without reading a claim token.
                journal_paths = [trace, *state.glob("*.json")]
                evidence = [path.read_text() for path in journal_paths if path.exists()]
                evidence.extend(json.dumps(cli("logs", agent, "--after", "0")) for agent in agents)
                verifier_set = set(verifiers.values())
                for document in evidence:
                    assert not re.search(r"execution[_-]mcp|/agent-executions/", document)
                    assert not any(
                        sha256(match.encode("ascii")).digest() in verifier_set
                        for match in re.findall(r"(?<![0-9a-f])[0-9a-f]{64}(?![0-9a-f])", document)
                    ), "execution capability appeared in local evidence"

            def activity(run):
                return request(origin, f"/v1/organizations/demo/activity/runs/{run['triggerRunId']}", key)

            def step_status(run):
                detail = activity(run)
                return [(step["id"], step["status"]) for step in detail["sequence"]["steps"]]

            def referenced_schema(prior_jobs, prior_turns):
                nonlocal server
                configure(cwd, 2, referenced=True)
                assert cli(*deploy_args, "--dry-run", extra=config_env, context="referenced schema validation") == valid
                deployment = cli(*deploy_args, extra=config_env, context="referenced schema deploy")
                assert deployment["active"] and deployment["workflows"] == 1
                expected_jobs, expected_turns = prior_jobs, prior_turns.copy()
                successful, rejected, agents = set(), set(), set()
                outcomes = []

                def verify_activity(run, statuses):
                    detail = activity(run)
                    assert [(step["id"], step["status"]) for step in detail["sequence"]["steps"]] == statuses
                    encoded = json.dumps(detail)
                    for private in (REF_NOTE, REF_BAD_AGENT, REF_BAD_REPO, key, bootstrap, enrollment, "synthetic-thread",
                                    "executionVerifier", "executionCapability"):
                        assert private not in encoded, "Referenced schema output leaked into activity"

                def new_job(prompt, model):
                    nonlocal expected_jobs
                    found = journals()
                    job, = found.keys() - expected_jobs.keys()
                    agents.add(verify_agent(found[job], prompt, model))
                    expected_jobs = found
                    return job

                for stage in REF_OUTPUT:
                    args = ("hub", "run", "sequence", "--project", "atlas", "--actor", "fixture",
                            "--delivery-key", f"referenced-{stage}", "--expected-version-id",
                            deployment["versionId"], "--input", f"stage={stage}")
                    run = cli(*args, extra=config_env, context=f"referenced schema {stage}")
                    assert run["workflowStatus"] == "running"
                    poll()
                    producer = new_job(ref_prompts[stage], MODELS[0])
                    expected_turns.append(ref_turns[stage])
                    assert delivered() == expected_turns
                    assert turns()[-1]["outputSchema"] == REF_DIRECT, "Worker did not receive a direct schema"

                    if stage == "valid":
                        verify_activity(run, [("producer", "succeeded"), ("review", "active")])
                        prompt = f"Review the referenced repository: {REPO}."
                        poll()
                        consumer = new_job(prompt, MODELS[1])
                        expected_turns.append(prompt)
                        assert delivered() == expected_turns and "outputSchema" not in turns()[-1]
                        successful.update((producer, consumer))
                        outcome = {**run, "workflowStatus": "succeeded"}
                        statuses = [("producer", "succeeded"), ("review", "succeeded")]
                    else:
                        rejected.add(producer)
                        outcome = {**run, "workflowStatus": "failed"}
                        statuses = [("producer", "failed"), ("review", "skipped")]
                    assert cli(*args, extra=config_env) == outcome
                    verify_activity(outcome, statuses)
                    outcomes.append((args, outcome, statuses))

                host.restart()
                stop_hub(server)
                server = start_hub(address, bootstrap, grants)
                assert hub_address(server) == address
                for args, outcome, statuses in outcomes:
                    assert cli(*args, extra=config_env) == outcome
                    verify_activity(outcome, statuses)
                    poll()
                assert journals() == expected_jobs and delivered() == expected_turns
                print("PASS: schema references expand before dispatch, validate nested output, and replay once")
                return successful, rejected, agents

            # Enrollment grants access; only a live connector poll establishes presence.
            poll()
            assert not journals() and not delivered()
            admitted = cli(*run_args, extra=config_env, context="manual delivery")
            assert admitted["workflowStatus"] == "running" and admitted["configuredTriggerName"] == "sequence"
            assert admitted["deliveryKey"] == "sequence-once" and admitted["origin"] == origin
            public_run = str(UUID(admitted["triggerRunId"]))
            UUID(admitted["providerEventReceiptId"])
            assert cli(*run_args, extra=config_env) == admitted
            assert not journals() and not delivered()

            poll()
            first = journals()
            first_job, = first
            assert first_job != public_run
            first_agent = verify_agent(first[first_job], PROMPTS[0], MODELS[0])
            assert delivered() == [PROMPTS[0]]
            assert cli(*run_args, extra=config_env) == admitted

            poll()
            second = journals()
            assert len(second) == 2 and second[first_job] == first[first_job]
            second_job, = second.keys() - first.keys()
            assert second_job != public_run
            second_agent = verify_agent(second[second_job], PROMPTS[1], MODELS[1])
            assert first_agent != second_agent and delivered() == list(PROMPTS)
            completed = {**admitted, "workflowStatus": "succeeded"}
            assert cli(*run_args, extra=config_env) == completed

            host.restart()
            for _ in range(2):
                assert cli(*run_args, extra=config_env) == completed
                poll()
            assert journals() == second and delivered() == list(PROMPTS)
            assert {row["id"] for row in cli("agent", "list")} == {first_agent, second_agent}
            print("PASS: sequential Hub steps, distinct execution jobs and agents, one public run and replay")

            configure(cwd, 2, structured=True)
            assert cli(*deploy_args, "--dry-run", extra=config_env, context="structured validation") == valid
            deployed = cli(*deploy_args, extra=config_env, context="structured deploy")
            assert deployed["active"] and deployed["version"] == 2 and deployed["workflows"] == 1, deployed
            assert deployed["versionId"] != version

            def structured_args(delivery, stage):
                return ("hub", "run", "sequence", "--project", "atlas", "--actor", "fixture",
                        "--delivery-key", delivery, "--expected-version-id", deployed["versionId"],
                        "--input", f"stage={stage}")

            poll()
            assert journals() == second and delivered() == list(PROMPTS)
            structured = structured_args("structured-once", "prod")
            admitted_structured = cli(*structured, extra=config_env, context="structured delivery")
            assert admitted_structured["workflowStatus"] == "running"
            structured_run = str(UUID(admitted_structured["triggerRunId"]))
            assert structured_run != public_run
            assert admitted_structured["providerEventReceiptId"] != admitted["providerEventReceiptId"]

            poll()
            prepared_jobs = journals()
            prepare_job, = prepared_jobs.keys() - second.keys()
            assert prepare_job != structured_run
            producer_agent = verify_agent(prepared_jobs[prepare_job], prepared, MODELS[0])
            assert turns()[-1]["outputSchema"] == SCHEMA
            assert delivered() == [*PROMPTS, prepared_turn]
            assert cli(*structured, extra=config_env) == admitted_structured

            poll()
            reviewed_jobs = journals()
            review_job, = reviewed_jobs.keys() - prepared_jobs.keys()
            assert review_job != structured_run
            consumer_agent = verify_agent(reviewed_jobs[review_job], reviewed, MODELS[1])
            assert producer_agent != consumer_agent and "outputSchema" not in turns()[-1]
            assert delivered() == [*PROMPTS, prepared_turn, reviewed]
            completed_structured = {**admitted_structured, "workflowStatus": "succeeded"}
            assert cli(*structured, extra=config_env) == completed_structured
            poll()
            assert cli(*run_args, extra=config_env) == completed
            assert cli(*structured, extra=config_env) == completed_structured
            assert journals() == reviewed_jobs and delivered() == [*PROMPTS, prepared_turn, reviewed]

            broken = structured_args("structured-malformed", "test")
            admitted_broken = cli(*broken, extra=config_env, context="malformed output delivery")
            assert admitted_broken["workflowStatus"] == "running"
            poll()
            malformed_jobs = journals()
            malformed_job, = malformed_jobs.keys() - reviewed_jobs.keys()
            malformed_agent = verify_agent(malformed_jobs[malformed_job], malformed, MODELS[0])
            assert turns()[-1]["outputSchema"] == SCHEMA
            failed = {**admitted_broken, "workflowStatus": "failed"}
            for _ in range(2):
                assert cli(*broken, extra=config_env) == failed
                poll()
            assert journals() == malformed_jobs and delivered() == [*PROMPTS, prepared_turn, reviewed, malformed_turn]
            assert {row["id"] for row in cli("agent", "list")} == {
                first_agent, second_agent, producer_agent, consumer_agent, malformed_agent,
            }
            print("PASS: structured output reaches only the exact next step; malformed output stops the run")

            if finish_execution_mcp:
                accepted_jobs = {first_job, second_job, prepare_job, review_job}
                local_agents = {first_agent, second_agent, producer_agent, consumer_agent, malformed_agent}
                verify_finish_audit(accepted_jobs, {malformed_job}, local_agents)
                host.restart()
                stop_hub(server)
                server = start_hub(address, bootstrap, grants)
                assert hub_address(server) == address
                for args, outcome in ((run_args, completed), (structured, completed_structured), (broken, failed)):
                    assert cli(*args, extra=config_env) == outcome
                    poll()
                assert journals() == malformed_jobs
                assert delivered() == [*PROMPTS, prepared_turn, reviewed, malformed_turn]
                verify_finish_audit(accepted_jobs, {malformed_job}, local_agents)
                ref_successful, ref_rejected, ref_agents = referenced_schema(
                    malformed_jobs, [*PROMPTS, prepared_turn, reviewed, malformed_turn],
                )
                verify_finish_audit(accepted_jobs | ref_successful, {malformed_job} | ref_rejected,
                                    local_agents | ref_agents)
                print("PASS: opt-in execution MCP completed each accepted job once across restart, with no leaked capability")
                return

            configure(cwd, 2, structured=True, conditional=True)
            assert cli(*deploy_args, "--dry-run", extra=config_env, context="conditional validation") == valid
            version_three = cli(*deploy_args, extra=config_env, context="conditional deploy")
            assert version_three["active"] and version_three["version"] == 3, version_three
            assert version_three["versionId"] not in {version, deployed["versionId"]}

            def conditional_args(delivery, stage):
                return ("hub", "run", "sequence", "--project", "atlas", "--actor", "fixture",
                        "--delivery-key", delivery, "--expected-version-id", version_three["versionId"],
                        "--input", f"stage={stage}")

            previous_turns = [*PROMPTS, prepared_turn, reviewed, malformed_turn]
            poll()
            assert journals() == malformed_jobs and delivered() == previous_turns
            skipped_args = conditional_args("conditions-all-skipped", "test")
            skipped = cli(*skipped_args, extra=config_env, context="all-skipped delivery")
            assert skipped["workflowStatus"] == "succeeded"
            skipped_steps = [(step, "skipped") for step in ("prepare", "unselected", "review")]
            assert step_status(skipped) == skipped_steps
            assert cli(*skipped_args, extra=config_env) == skipped
            poll()
            assert journals() == malformed_jobs and delivered() == previous_turns

            selected_args = conditional_args("conditions-select-review", "prod")
            selected = cli(*selected_args, extra=config_env, context="conditional delivery")
            assert selected["workflowStatus"] == "running"
            assert selected["triggerRunId"] != skipped["triggerRunId"]
            assert selected["providerEventReceiptId"] != skipped["providerEventReceiptId"]
            poll()
            after_producer = journals()
            producer, = after_producer.keys() - malformed_jobs.keys()
            assert producer != selected["triggerRunId"]
            verify_agent(after_producer[producer], prepared, MODELS[0])
            assert delivered() == [*previous_turns, prepared_turn]
            assert cli(*selected_args, extra=config_env) == selected
            assert step_status(selected) == [
                ("prepare", "succeeded"), ("unselected", "skipped"), ("review", "active"),
            ]

            poll()
            final_jobs = journals()
            consumer, = final_jobs.keys() - after_producer.keys()
            assert consumer != selected["triggerRunId"]
            verify_agent(final_jobs[consumer], reviewed, MODELS[1])
            final_turns = [*previous_turns, prepared_turn, reviewed]
            assert delivered() == final_turns
            selected_done = {**selected, "workflowStatus": "succeeded"}
            selected_steps = [("prepare", "succeeded"), ("unselected", "skipped"), ("review", "succeeded")]
            assert cli(*selected_args, extra=config_env) == selected_done
            assert step_status(selected_done) == selected_steps

            stop_hub(server)
            server = start_hub(address, bootstrap, grants)
            assert hub_address(server) == address
            assert cli(*skipped_args, extra=config_env) == skipped
            assert cli(*selected_args, extra=config_env) == selected_done
            assert step_status(skipped) == skipped_steps
            assert step_status(selected_done) == selected_steps
            for _ in range(2):
                poll()
            assert journals() == final_jobs and delivered() == final_turns
            print("PASS: input and prior-output conditions skip jobs, and receipts survive Hub restart")

            configure(cwd, 2, routed=True)
            assert cli(*deploy_args, "--dry-run", extra=config_env, context="output routing validation") == valid
            routed = cli(*deploy_args, extra=config_env, context="output routing deploy")
            assert routed["active"] and routed["version"] == 4, routed

            def routed_args(stage):
                return ("hub", "run", "sequence", "--project", "atlas", "--actor", "fixture",
                        "--delivery-key", f"routed-{stage}", "--expected-version-id", routed["versionId"],
                        "--input", f"stage={stage}")

            expected_jobs, expected_turns = final_jobs, final_turns.copy()
            terminal = []
            for stage, selected_model in (("prod", MODELS[1]), ("alt", MODELS[0])):
                args = routed_args(stage)
                admitted_route = cli(*args, extra=config_env, context=f"output routed delivery ({stage})")
                assert admitted_route["workflowStatus"] == "running", admitted_route
                poll()
                producer_jobs = journals()
                producer, = producer_jobs.keys() - expected_jobs.keys()
                verify_agent(producer_jobs[producer], f"Choose the fixture repository for {stage}.", MODELS[0])
                expected_turns.append(routed_turns[stage])
                assert delivered() == expected_turns and turns()[-1]["outputSchema"] == ROUTE_SCHEMA
                assert cli(*args, extra=config_env) == admitted_route

                poll()
                expected_jobs = journals()
                consumer, = expected_jobs.keys() - producer_jobs.keys()
                assert consumer != admitted_route["triggerRunId"]
                verify_agent(expected_jobs[consumer], reviewed, selected_model)
                expected_turns.append(reviewed)
                assert delivered() == expected_turns and "outputSchema" not in turns()[-1]
                completed_route = {**admitted_route, "workflowStatus": "succeeded"}
                assert cli(*args, extra=config_env) == completed_route
                terminal.append((args, completed_route))

            for stage, run_status, consumer_status in (
                ("test", "failed", "failed"), ("skip", "succeeded", "skipped"),
            ):
                args = routed_args(stage)
                result = cli(*args, extra=config_env, context=f"skipped route producer ({stage})")
                assert result["workflowStatus"] == run_status, result
                assert step_status(result) == [("prepare", "skipped"), ("review", consumer_status)]
                poll()
                assert journals() == expected_jobs and delivered() == expected_turns
                terminal.append((args, result))

            stop_hub(server)
            server = start_hub(address, bootstrap, grants)
            assert hub_address(server) == address
            for args, result in terminal:
                assert cli(*args, extra=config_env) == result
                poll()
            assert journals() == expected_jobs and delivered() == expected_turns
            print("PASS: prior output selects the granted agent model; skipped outputs never dispatch a job")

            configure(cwd, 2, named_values=True)
            assert cli(*deploy_args, "--dry-run", extra=config_env, context="named values validation") == valid
            values = cli(*deploy_args, extra=config_env, context="named values deploy")
            assert values["active"] and values["version"] == 5 and values["workflows"] == 1, values

            def value_args(delivery, value=None):
                args = ("hub", "run", "sequence", "--project", "atlas", "--actor", "fixture",
                        "--delivery-key", delivery, "--expected-version-id", values["versionId"])
                return args if value is None else (*args, "--input", f"value={value}")

            output_args = value_args("named-values-output")
            override_args = value_args("named-values-override", VALUE_OVERRIDE)
            skipped_args = value_args("named-values-unselected", "skip")
            using_output = cli(*output_args, extra=config_env, context="named values from step output")
            assert using_output["workflowStatus"] == "running", using_output
            assert cli(*output_args, extra=config_env) == using_output
            poll()
            value_jobs = journals()
            producer, = value_jobs.keys() - expected_jobs.keys()
            assert producer != using_output["triggerRunId"]
            verify_agent(value_jobs[producer], VALUE_PREPARE, MODELS[0])
            expected_turns.append(value_producer_turn)
            assert delivered() == expected_turns and turns()[-1]["outputSchema"] == VALUE_SCHEMA
            assert step_status(using_output) == [("producer", "succeeded"), ("review", "active")]

            host.restart()
            stop_hub(server)
            server = start_hub(address, bootstrap, grants)
            assert hub_address(server) == address
            assert cli(*output_args, extra=config_env) == using_output
            assert journals() == value_jobs and delivered() == expected_turns

            value_results = []
            for args, known_run, source, label in (
                (output_args, using_output, "succeeded", VALUE_OUTPUT),
                (override_args, None, "skipped", VALUE_OVERRIDE),
            ):
                accepted = known_run or cli(*args, extra=config_env, context="named values from input")
                assert accepted["workflowStatus"] == "running", accepted
                assert cli(*args, extra=config_env) == accepted
                assert step_status(accepted) == [("producer", source), ("review", "active")]
                poll()
                new_jobs = journals()
                consumer, = new_jobs.keys() - value_jobs.keys()
                assert consumer != accepted["triggerRunId"]
                prompt = f"Chosen: {label}\nChain: {label}"
                verify_agent(new_jobs[consumer], prompt, MODELS[1])
                value_jobs = new_jobs
                expected_turns.append(prompt)
                assert delivered() == expected_turns and "outputSchema" not in turns()[-1]
                result = {**accepted, "workflowStatus": "succeeded"}
                assert cli(*args, extra=config_env) == result
                assert step_status(result) == [("producer", source), ("review", "succeeded")]
                value_results.append((args, result))

            unselected = cli(*skipped_args, extra=config_env, context="named values skip both steps")
            assert unselected["workflowStatus"] == "succeeded", unselected
            assert step_status(unselected) == [("producer", "skipped"), ("review", "skipped")]
            value_results.append((skipped_args, unselected))
            assert len({result["triggerRunId"] for _, result in value_results}) == len(value_results)
            assert len({result["providerEventReceiptId"] for _, result in value_results}) == len(value_results)

            stop_hub(server)
            server = start_hub(address, bootstrap, grants)
            assert hub_address(server) == address
            for args, result in value_results:
                assert cli(*args, extra=config_env) == result
                poll()
            assert journals() == value_jobs and delivered() == expected_turns
            print("PASS: chained named values preserve literal prompts and do not repeat jobs after restart")

            configure(cwd, 2, computed_route=True)
            workflow_file = cwd / ".paseo/workflows/sequence.yml"
            valid_workflow = workflow_file.read_text(encoding="utf-8")
            for invalid in ("prompt", "unbounded"):
                workflow = json.loads(valid_workflow)
                if invalid == "prompt":
                    workflow["values"]["chosen"] = condition("paseo.prompt ?? steps.producer.outputs.agent")
                else:
                    del workflow["inputs"]["agent"]["choices"]
                workflow_file.write_text(json.dumps(workflow), encoding="utf-8")
                error = cli(*deploy_args, "--dry-run", fail=True, extra=config_env,
                            context=f"reject computed route via {invalid}")
                assert "Hub HTTP 422" in error, error
            workflow_file.write_text(valid_workflow, encoding="utf-8")
            assert cli(*deploy_args, "--dry-run", extra=config_env, context="computed routing validation") == valid
            computed = cli(*deploy_args, extra=config_env, context="computed routing deploy")
            assert computed["active"] and computed["version"] == 6 and computed["workflows"] == 1, computed

            def computed_args(delivery, stage, agent=None):
                args = ("hub", "run", "sequence", "--project", "atlas", "--actor", "fixture",
                        "--delivery-key", delivery, "--expected-version-id", computed["versionId"],
                        "--input", f"stage={stage}")
                return args if agent is None else (*args, "--input", f"agent={agent}")

            computed_jobs = value_jobs
            computed_results = []
            cli(*computed_args("computed-invalid-input", "select", "outside"), fail=True,
                extra=config_env, context="reject agent outside the input choices")
            poll()
            assert journals() == computed_jobs and delivered() == expected_turns

            for override, selected_name, selected_model in (
                (None, "review", MODELS[1]), ("prepare", "prepare", MODELS[0]),
            ):
                args = computed_args(f"computed-{selected_name}", "select", override)
                running = cli(*args, extra=config_env, context=f"computed route {selected_name}")
                assert running["workflowStatus"] == "running", running
                assert cli(*args, extra=config_env) == running
                if override is None:
                    poll()
                    new_jobs = journals()
                    producer, = new_jobs.keys() - computed_jobs.keys()
                    assert producer != running["triggerRunId"]
                    verify_agent(new_jobs[producer], "Select the fixture agent for select.", MODELS[0])
                    computed_jobs = new_jobs
                    expected_turns.append(computed_turns["select"])
                    assert delivered() == expected_turns and turns()[-1]["outputSchema"] == COMPUTED_ROUTE_SCHEMA
                producer_status = "succeeded" if override is None else "skipped"
                assert step_status(running) == [("producer", producer_status), ("review", "active")]
                poll()
                new_jobs = journals()
                consumer, = new_jobs.keys() - computed_jobs.keys()
                assert consumer != running["triggerRunId"]
                prompt = f"Run with {selected_name} for select."
                verify_agent(new_jobs[consumer], prompt, selected_model)
                computed_jobs = new_jobs
                expected_turns.append(prompt)
                assert delivered() == expected_turns and "outputSchema" not in turns()[-1]
                finished = {**running, "workflowStatus": "succeeded"}
                assert cli(*args, extra=config_env) == finished
                assert step_status(finished) == [("producer", producer_status), ("review", "succeeded")]
                computed_results.append((args, finished))

            bad_output_args = computed_args("computed-invalid-output", "invalid")
            bad_output = cli(*bad_output_args, extra=config_env, context="computed route invalid output")
            assert bad_output["workflowStatus"] == "running"
            poll()
            new_jobs = journals()
            producer, = new_jobs.keys() - computed_jobs.keys()
            verify_agent(new_jobs[producer], "Select the fixture agent for invalid.", MODELS[0])
            computed_jobs = new_jobs
            expected_turns.append(computed_turns["invalid"])
            invalid_done = {**bad_output, "workflowStatus": "failed"}
            assert cli(*bad_output_args, extra=config_env) == invalid_done
            assert step_status(invalid_done) == [("producer", "failed"), ("review", "skipped")]
            computed_results.append((bad_output_args, invalid_done))

            missing_args = computed_args("computed-missing-output", "missing")
            missing_output = cli(*missing_args, extra=config_env, context="computed route missing output")
            assert missing_output["workflowStatus"] == "failed"
            assert step_status(missing_output) == [("producer", "skipped"), ("review", "failed")]
            computed_results.append((missing_args, missing_output))
            assert len({run["triggerRunId"] for _, run in computed_results}) == len(computed_results)
            for args, run in computed_results:
                assert cli(*args, extra=config_env) == run
                poll()
                assert journals() == computed_jobs and delivered() == expected_turns
            print("PASS: finite named values select the exact agent; invalid and missing routes release no job")

            configure(cwd, 2, inline_prompt=True)
            valid_workflow = workflow_file.read_text(encoding="utf-8")
            for inactive_ref in ("paseo.inputs.unknown", "steps.producer.outputs.unknown"):
                invalid = json.loads(valid_workflow)
                invalid["steps"][1]["prompt"] = "Hidden: " + condition(f"'safe' ?? {inactive_ref}")
                workflow_file.write_text(json.dumps(invalid), encoding="utf-8")
                error = cli(*deploy_args, "--dry-run", fail=True, extra=config_env,
                            context=f"reject inactive inline reference {inactive_ref}")
                assert "Hub HTTP 422" in error, error
            workflow_file.write_text(valid_workflow, encoding="utf-8")
            assert cli(*deploy_args, "--dry-run", extra=config_env, context="inline prompt validation") == valid
            inline = cli(*deploy_args, extra=config_env, context="inline prompt deploy")
            assert inline["active"] and inline["version"] == 7 and inline["workflows"] == 1, inline

            def inline_args(stage, label=None):
                args = ("hub", "run", "sequence", "--project", "atlas", "--actor", "fixture",
                        "--delivery-key", f"inline-{stage}", "--expected-version-id", inline["versionId"],
                        "--input", f"stage={stage}")
                return args if label is None else (*args, "--input", f"label={label}")

            inline_jobs = computed_jobs
            inline_results = []
            for stage, supplied, label, badge in (
                ("produce", None, INLINE_OUTPUT, "from-output"),
                ("override", INLINE_OVERRIDE, INLINE_OVERRIDE, INLINE_OVERRIDE),
            ):
                args = inline_args(stage, supplied)
                admitted_inline = cli(*args, extra=config_env, context=f"inline expression ({stage})")
                assert admitted_inline["workflowStatus"] == "running", admitted_inline
                assert cli(*args, extra=config_env) == admitted_inline
                if stage == "produce":
                    poll()
                    producer_jobs = journals()
                    producer, = producer_jobs.keys() - inline_jobs.keys()
                    assert producer != admitted_inline["triggerRunId"]
                    verify_agent(producer_jobs[producer], INLINE_PRODUCER, MODELS[0])
                    inline_jobs = producer_jobs
                    expected_turns.append(inline_producer_turn)
                    assert delivered() == expected_turns and turns()[-1]["outputSchema"] == VALUE_SCHEMA
                producer_status = "succeeded" if stage == "produce" else "skipped"
                assert step_status(admitted_inline) == [("producer", producer_status), ("review", "active")]
                poll()
                consumer_jobs = journals()
                consumer, = consumer_jobs.keys() - inline_jobs.keys()
                assert consumer != admitted_inline["triggerRunId"]
                prompt = f"Selected: {label}\nBadge: {badge}"
                verify_agent(consumer_jobs[consumer], prompt, MODELS[1])
                inline_jobs = consumer_jobs
                expected_turns.append(prompt)
                assert delivered() == expected_turns and "outputSchema" not in turns()[-1]
                finished = {**admitted_inline, "workflowStatus": "succeeded"}
                assert cli(*args, extra=config_env) == finished
                assert step_status(finished) == [("producer", producer_status), ("review", "succeeded")]
                inline_results.append((args, finished))

            unavailable_args = inline_args("missing")
            unavailable = cli(*unavailable_args, extra=config_env, context="inline expression missing output")
            assert unavailable["workflowStatus"] == "failed", unavailable
            assert step_status(unavailable) == [("producer", "skipped"), ("review", "failed")]
            inline_results.append((unavailable_args, unavailable))
            poll()
            assert journals() == inline_jobs and delivered() == expected_turns

            stop_hub(server)
            server = start_hub(address, bootstrap, grants)
            assert hub_address(server) == address
            for args, result in inline_results:
                assert cli(*args, extra=config_env) == result
                poll()
                assert journals() == inline_jobs and delivered() == expected_turns
            print("PASS: inline prompt expressions resolve bounded fallbacks without expanding inserted text")
            _, ref_rejected, ref_agents = referenced_schema(inline_jobs, expected_turns)
            verify_finish_audit(set(), ref_rejected, ref_agents)


        finally:
            stop_hub(server)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--finish-execution-mcp", action="store_true",
                        help="exercise structured and plain completion via the negotiated tool")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-hub-sequence-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(),
                 finish_execution_mcp=args.finish_execution_mcp)
