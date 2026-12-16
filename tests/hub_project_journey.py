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
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"codex": {"command": sys.executable, "args": ["-B", str(provider), "codex"]}},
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
                          {"scopes": ["configure", "dispatch"]})["token"]
            worker = request(origin, "/v1/organizations/demo/workers", bootstrap,
                             {"name": "worker", "workspaces": [workspace]})

            def poll():
                subprocess.run(
                    [connector, "--hub", origin, "--once", "--worker", worker["id"],
                     "--state", root / "connector", "--pilsner", binary, "--pilsner-home", home,
                     "--allow-workspace", workspace, "--allow-provider", "codex"],
                    env={**env, "PILSNER_HUB_WORKER_TOKEN": worker["token"]}, cwd=root,
                    timeout=75, check=True,
                )

            config = {"name": "atlas", "agents": {"dev": {"provider": "codex"}},
                      "environments": {"local": {"kind": "daemon", "daemon": "worker", "cwd": str(cwd)}}}
            workflow = {"name": "check", "on": "manual.run", "steps": [{
                "id": "build", "environment": "local", "agent": "dev",
                "prompt": "Review the project binding", "max_runtime": "2m",
            }]}
            bundle = {"files": [{"path": ".paseo/hub.yml", "content": json.dumps(config)},
                                {"path": ".paseo/workflows/check.yml", "content": json.dumps(workflow)}]}
            installed = request(origin, "/api/v1/configurations/install", key, bundle)
            assert installed["version"] == 1 and installed["active"]
            poll()
            job = {"projectSlug": "atlas", "trigger": "check", "deliveryKey": "one",
                   "expectedVersionId": installed["versionId"], "input": None, "actor": "fixture"}
            first = request(origin, "/api/v1/manual-runs", key, job)
            assert first["workflowStatus"] == "running"
            poll()
            host.restart()
            assert request(origin, "/api/v1/configurations/install", key, bundle) == installed
            replay = request(origin, "/api/v1/manual-runs", key, job)
            assert replay == {**first, "workflowStatus": "succeeded"}, replay["workflowStatus"]
            poll()
            journal = root / "connector" / (first["triggerRunId"] + ".json")
            agent = json.loads(journal.read_text())["agent_id"]
            entries = cli("logs", agent, "--after", "0")
            assert [row["data"]["text"] for row in entries if row["kind"] == "user_message"] == [
                "Review the project binding"
            ]
            assert sum(row["kind"] == "completed" for row in entries) == 1
            print("PASS: Hub install, live connector claim, one local turn, restart and idempotent replay")
        finally:
            if server.poll() is None:
                server.terminate()
                try:
                    server.wait(timeout=20)
                except subprocess.TimeoutExpired:
                    server.kill()
                    server.wait(timeout=10)
