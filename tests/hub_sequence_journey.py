#!/usr/bin/env python3
"""Exercise one two-step manual Hub run through real connector processes."""
import json
import os
from pathlib import Path
import secrets
import selectors
import subprocess
import sys
import tempfile
import urllib.request
from uuid import UUID

from mcp_fixture import FixtureHost


PROMPTS = ("Prepare the fixture for prod. Keep line one exactly.",
           "Review the fixture for prod. Use this prompt only.")
MODELS = ("fixture-prepare", "fixture-review")


def request(origin, path, token, body):
    req = urllib.request.Request(
        origin + path, data=json.dumps(body).encode(),
        headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=20) as response:
        payload = response.read()
        return json.loads(payload) if payload else None


def configure(cwd, count):
    workflows = cwd / ".paseo/workflows"
    workflows.mkdir(parents=True, exist_ok=True)
    (cwd / ".paseo/hub.yml").write_text(json.dumps({
        "name": "atlas",
        "agents": {name: {"provider": "codex", "model": model}
                   for name, model in zip(("prepare", "review"), MODELS)},
        "environments": {"local": {"kind": "daemon", "daemon": "worker", "cwd": str(cwd)}},
    }), encoding="utf-8")
    (workflows / "sequence.yml").write_text(json.dumps({
        "name": "sequence", "on": "manual.run",
        "inputs": {"stage": {"type": "string", "required": True, "choices": ["test", "prod"]}},
        "steps": [
            {"id": "prepare", "environment": "local", "agent": "prepare",
             "prompt": "Prepare the fixture for ${{ paseo.inputs.stage }}. Keep line one exactly.",
             "max_runtime": "2m"},
            {"id": "review", "environment": "local", "agent": "review",
             "prompt": "Review the fixture for ${{ paseo.inputs.stage }}. Use this prompt only.",
             "max_runtime": "2m"},
        ][:count],
    }), encoding="utf-8")


def exercise(binary, root):
    hub = binary.with_name("pilsner-hub")
    connector = binary.with_name("pilsner-hub-connector")
    provider = Path(__file__).resolve().parents[1] / "crates/providers/tests/provider_fixture.py"
    home, cwd, state = root / "host", root / "project", root / "connector"
    home.mkdir(mode=0o700)
    cwd.mkdir()
    state.mkdir(mode=0o700)
    trace = root / "provider.jsonl"
    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {"command": sys.executable, "args": ["-B", str(provider), "codex"],
                      "probe": False, "env": {"CODEX_CONTROLS_LOG": str(trace)}},
        },
    }))
    configure(cwd, 1)

    def cli(*args, extra=None, context="CLI command"):
        result = subprocess.run(
            [binary, "--home", home, "--json", *args], env={**env, **(extra or {})},
            cwd=cwd, timeout=45, capture_output=True, text=True,
        )
        assert result.returncode == 0, f"{context} failed: {result.stderr.strip()}"
        return json.loads(result.stdout)

    def delivered():
        if not trace.exists():
            return []
        frames = [json.loads(line) for line in trace.read_text().splitlines()]
        return [frame["params"]["input"][0]["text"]
                for frame in frames if frame["method"] == "turn/start"]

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
        server = subprocess.Popen(
            [hub, "--database", root / "hub.db", "--bind", "127.0.0.1:0", "--project-grants", grants],
            env={**env, "PILSNER_HUB_BOOTSTRAP_TOKEN": bootstrap},
            stderr=subprocess.PIPE, text=True, cwd=root,
        )
        try:
            with selectors.DefaultSelector() as ready:
                ready.register(server.stderr, selectors.EVENT_READ)
                assert ready.select(timeout=60), "Hub did not start"
                ready_line = server.stderr.readline().strip()
            assert ready_line.startswith("Pilsner Hub listening on 127.0.0.1:"), ready_line
            origin = "http://" + ready_line.split()[-1]
            request(origin, "/v1/organizations", bootstrap, {"id": "demo", "title": "Demo"})
            keys = "/v1/organizations/demo/keys"
            key = request(origin, keys, bootstrap, {"scopes": ["configure", "dispatch", "projects:read"]})["token"]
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
                subprocess.run(
                    [connector, "--saved", "--once", "--state", state, "--pilsner", binary,
                     "--pilsner-home", home, "--allow-workspace", workspace, "--allow-provider", "codex"],
                    env=env, cwd=root, timeout=75, check=True,
                )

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
        finally:
            if server.poll() is None:
                server.terminate()
                try:
                    server.wait(timeout=20)
                except subprocess.TimeoutExpired:
                    server.kill()
                    server.wait(timeout=10)
            server.stderr.close()


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-hub-sequence-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
