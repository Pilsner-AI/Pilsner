#!/usr/bin/env python3
"""Qualify the Hub execution MCP wire contract with a disposable sequence and worker."""

import json
import os
from pathlib import Path
import secrets
import selectors
import subprocess
import sys
import tempfile
from urllib.error import HTTPError
from urllib.request import Request, urlopen
from uuid import UUID

ORG = "/v1/organizations/demo"
WORKSPACE = "ws_fixture_execution"
PROTOCOL = "2025-11-25"
PRIVATE = "PRIVATE-FINISH-OUTPUT"
SCHEMA = {"type": "object", "additionalProperties": False, "required": ["label"],
          "properties": {"label": {"type": "string"}}}
CAPS = {"x-pilsner-execution-mcp": "1", "x-pilsner-project-binding": "1",
        "x-pilsner-step-output": "1"}
INITIALIZE = {"protocolVersion": PROTOCOL, "capabilities": {},
              "clientInfo": {"name": "pinned-execution-fixture", "version": "1.0.0"}}


def exercise(binary, root):
    cwd, home = root / "project", root / "home"
    cwd.mkdir()
    home.mkdir(mode=0o700)
    workflows = cwd / ".paseo/workflows"
    workflows.mkdir(parents=True)
    (cwd / ".paseo/hub.yml").write_text(json.dumps({
        "name": "atlas",
        "agents": {"fixture": {"provider": "codex"}},
        "environments": {"local": {"kind": "daemon", "daemon": "worker", "cwd": str(cwd)}},
    }), encoding="utf-8")

    def step(id_, prompt, **extras):
        return {"id": id_, "environment": "local", "agent": "fixture", "prompt": prompt, **extras}

    for name, steps in (
        ("legacy", [step("only", "Fixture single step.")]),
        ("sequence", [
            step("producer", "Return a fixture label.", output={"schema": SCHEMA}),
            step("review", "Review this label: ${{ steps.producer.outputs.label }}."),
        ]),
    ):
        (workflows / (name + ".yml")).write_text(json.dumps({
            "name": name, "on": "manual.run", "steps": steps,
        }), encoding="utf-8")
    grants = root / "grants.json"
    grants.write_text(json.dumps({"version": 1, "projects": [{
        "organization": "demo", "projectSlug": "atlas", "environments": {
            "local": {"daemon": "worker", "workspaceId": WORKSPACE, "cwd": str(cwd), "providers": ["codex"]},
        },
    }]}), encoding="utf-8")

    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1", "TOKIO_WORKER_THREADS": "2"}
    bootstrap = secrets.token_hex(32)
    credentials = [bootstrap]

    def start(bind):
        return subprocess.Popen([
            binary.with_name("pilsner-hub"), "--database", root / "hub.db",
            "--bind", bind, "--project-grants", grants,
        ], env={**env, "PILSNER_HUB_BOOTSTRAP_TOKEN": bootstrap}, cwd=root,
            stderr=subprocess.PIPE, stdout=subprocess.DEVNULL, text=True)

    def listen(child):
        with selectors.DefaultSelector() as waiting:
            waiting.register(child.stderr, selectors.EVENT_READ)
            assert waiting.select(timeout=45), "Hub did not announce a listener"
            line = child.stderr.readline().strip()
        assert line.startswith("Pilsner Hub listening on 127.0.0.1:"), "Unexpected Hub listener"
        return line.split()[-1]

    def stop(child):
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=15)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=10)
        child.stderr.close()

    def http(method, path, token, body=None, *, status=200, headers=None):
        headers = {"Authorization": "Bearer " + token, "Content-Type": "application/json", **(headers or {})}
        req = Request(origin + path, method=method, headers=headers,
                      data=None if body is None else json.dumps(body).encode())
        try:
            response = urlopen(req, timeout=15)
        except HTTPError as error:
            response = error
        with response:
            assert response.status == status, f"{method} status {response.status}; expected {status}"
            text = response.read(256 * 1024).decode("utf-8")
            if not text:
                return None
            if response.headers.get_content_type() == "text/event-stream":
                data = [line[len("data:"):].lstrip() for line in text.splitlines()
                        if line.startswith("data:")]
                assert len(data) == 1, "Expected one JSON-RPC response event"
                return json.loads(data[0])
            return json.loads(text)

    def cli(*args):
        response = subprocess.run([binary, "--home", home, "--json", *args], cwd=cwd,
                                  env={**env, "PILSNER_HUB_URL": origin, "PILSNER_HUB_API_KEY": key},
                                  capture_output=True, text=True, timeout=45)
        assert response.returncode == 0, "Fixture CLI failed: " + " ".join(args[:2])
        assert PRIVATE not in response.stdout + response.stderr, "CLI exposed step output"
        return json.loads(response.stdout)

    def redacted(reply):
        contents = json.dumps(reply)
        assert not any(token in contents for token in credentials), "A response exposed credentials"
        assert PRIVATE not in contents, "A response exposed step output"

    server = start("127.0.0.1:0")
    try:
        address = listen(server)
        origin = "http://" + address
        http("POST", "/v1/organizations", bootstrap, {"id": "demo", "title": "Demo"}, status=201)
        key = http("POST", ORG + "/keys", bootstrap, {
            "scopes": ["configure", "dispatch", "projects:read", "activity"],
        }, status=201)["token"]
        worker = http("POST", ORG + "/workers", bootstrap,
                      {"name": "worker", "workspaces": [WORKSPACE]}, status=201)
        credentials.extend([key, worker["token"]])
        worker_path = "/v1/workers/" + worker["id"]

        def claim():
            return http("POST", worker_path + "/claim", worker["token"], headers=CAPS)["job"]

        def capability(job):
            credentials.append(job["lease_token"])
            route = job.get("execution_mcp")
            assert isinstance(route, dict) and set(route) == {"path", "token"}, "Missing execution capability"
            assert route["path"] == f"/agent-executions/{job['run_id']}/mcp", "Wrong capability path"
            assert isinstance(route["token"], str) and len(route["token"]) >= 16, "Invalid capability token"
            assert route["token"] not in credentials, "Capability must differ from worker and lease tokens"
            credentials.append(route["token"])
            return route

        def mcp(route, method, params=None, *, token=None, status=200):
            rid = secrets.token_hex(8)
            message = {"jsonrpc": "2.0", "id": rid, "method": method}
            if params is not None:
                message["params"] = params
            reply = http("POST", route["path"], token or route["token"], message, status=status, headers={
                "Accept": "application/json, text/event-stream", "MCP-Protocol-Version": PROTOCOL,
            })
            redacted(reply)
            if status == 200:
                assert reply["jsonrpc"] == "2.0" and reply["id"] == rid, "Invalid MCP correlation"
                return reply["result"]

        def finish(route, arguments, *, error=False):
            result = mcp(route, "tools/call", {"name": "finish_execution", "arguments": arguments})
            assert bool(result.get("isError")) == error, "Unexpected MCP completion outcome"
            assert result["content"] and all(
                part.get("type") == "text" and isinstance(part.get("text"), str)
                for part in result["content"]
            ), "Unexpected MCP completion content"
            return result

        def run_args(workflow, delivery):
            return ("hub", "run", workflow, "--project", "atlas", "--delivery-key", delivery,
                    "--actor", "fixture", "--expected-version-id", version)

        assert claim() is None  # A verified poll establishes worker presence.
        deployed = cli("hub", "deploy", "--project", "atlas")
        assert deployed["active"] and deployed["workflows"] == 2
        version = deployed["versionId"]
        legacy_args = run_args("legacy", "legacy-rest")
        legacy = cli(*legacy_args)
        job = claim()
        assert job and job["run_id"] == legacy["triggerRunId"]
        assert not job.get("execution_mcp"), "Plain single job unexpectedly received MCP authority"
        credentials.append(job["lease_token"])
        http("POST", worker_path + "/runs/" + job["run_id"], worker["token"], {
            "lease_token": job["lease_token"], "status": "succeeded",
        }, status=204)
        assert cli(*legacy_args) == {**legacy, "workflowStatus": "succeeded"}

        run = run_args("sequence", "execution-mcp")
        admitted = cli(*run)
        assert admitted["workflowStatus"] == "running"
        UUID(admitted["triggerRunId"])
        UUID(admitted["providerEventReceiptId"])
        producer = claim()
        assert producer and producer["prompt"] == "Return a fixture label."
        assert producer["output_schema"] == SCHEMA
        first = capability(producer)
        for wrong in (worker["token"], producer["lease_token"]):
            mcp(first, "tools/list", token=wrong, status=401)

        init = mcp(first, "initialize", INITIALIZE)
        assert init["protocolVersion"] == PROTOCOL and "tools" in init["capabilities"]
        assert all(isinstance(init["serverInfo"][key], str) for key in ("name", "version"))
        tool, = mcp(first, "tools/list")["tools"]
        assert tool["name"] == "finish_execution", "Unexpected tool exposure"
        schema = tool["inputSchema"]
        assert schema["type"] == "object" and schema["additionalProperties"] is False
        assert schema["required"] == ["output"]
        assert all(schema["properties"]["output"].get(k) == v for k, v in SCHEMA.items())

        for bad in ({}, {"output": {"label": 8}}, {"output": {"label": "allowed", "extra": True}}):
            assert finish(first, bad, error=True)["_meta"]["pilsnerError"] == "invalid_output"
            assert claim() is None and cli(*run) == admitted
        submitted = {"output": {"label": PRIVATE}}
        accepted = finish(first, submitted)
        assert finish(first, submitted) == accepted
        conflict = finish(first, {"output": {"label": "changed"}}, error=True)
        assert conflict.get("_meta", {}).get("pilsnerError") != "invalid_output"

        stop(server)
        server = start(address)
        assert listen(server) == address
        assert cli(*run) == admitted
        successor = claim()
        assert successor and successor["run_id"] != producer["run_id"]
        assert successor["prompt"] == f"Review this label: {PRIVATE}.", "Wrong successor prompt"
        second = capability(successor)
        mcp(second, "tools/list", token=first["token"], status=401)
        tool, = mcp(second, "tools/list")["tools"]
        assert tool["name"] == "finish_execution"
        finish(second, {})
        finished = {**admitted, "workflowStatus": "succeeded"}
        assert cli(*run) == finished and claim() is None
        detail = http("GET", ORG + f"/activity/runs/{admitted['triggerRunId']}", key)
        redacted(detail)
        assert [row["status"] for row in detail["sequence"]["steps"]] == ["succeeded", "succeeded"]

        other_args = run_args("sequence", "before-revoke")
        other = cli(*other_args)
        active = claim()
        assert active and active["run_id"] not in {producer["run_id"], successor["run_id"]}
        revocable = capability(active)
        assert len(mcp(revocable, "tools/list")["tools"]) == 1
        http("DELETE", ORG + worker_path.removeprefix("/v1"), bootstrap, status=204)
        mcp(revocable, "tools/list", status=401)
        mcp(revocable, "tools/call", {"name": "finish_execution", "arguments": submitted}, status=401)
        assert cli(*other_args) == {**other, "workflowStatus": "failed"}

        stop(server)
        server = start(address)
        assert listen(server) == address
        assert cli(*run) == finished
        mcp(revocable, "tools/list", status=401)
    finally:
        stop(server)
    print("PASS: Hub execution MCP discovery, retry, structured handoff, restart and revocation")


if __name__ == "__main__":
    assert len(sys.argv) == 2, "usage: hub_execution_mcp_journey.py /absolute/path/to/pilsner"
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-hub-execution-mcp-") as temporary:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(temporary).resolve())
