#!/usr/bin/env python3
"""Deliver agent replies through the real connector and a synthetic ACP provider."""
import hashlib
import hmac
import http.server
import json
import os
from pathlib import Path
import secrets
import selectors
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from uuid import UUID

from mcp_fixture import FixtureHost


def request(origin, path, token, body=None, *, method=None, headers=None):
    raw = (body if isinstance(body, bytes) else json.dumps(body).encode()) if body is not None else None
    req = urllib.request.Request(origin + path, raw, method=method, headers={
        "Authorization": "Bearer " + token, "Content-Type": "application/json", **(headers or {}),
    })
    with urllib.request.urlopen(req, timeout=15) as response:
        raw = response.read()
        return json.loads(raw) if raw else None


def provider():
    endpoint = token = None
    for line in sys.stdin:
        req = json.loads(line)
        params = req["params"]
        if req["method"] == "initialize":
            result = {"protocolVersion": 1, "agentCapabilities": {
                "loadSession": True, "mcpCapabilities": {"http": True},
            }}
        elif req["method"] in ("session/new", "session/load"):
            server, = params["mcpServers"]
            assert server["name"] == "pilsner_hub_trigger" and server["type"] == "http"
            endpoint = server["url"]
            assert endpoint.startswith("http://127.0.0.1:") and "/trigger-sessions/" in endpoint
            auth, = server["headers"]
            assert auth["name"].lower() == "authorization"
            prefix, token = auth["value"].split(" ", 1)
            assert prefix == "Bearer" and len(token) == 64
            result = {"sessionId": "reply-fixture-session"}
        elif req["method"] == "session/prompt":
            prompt = "\n".join(part["text"] for part in params["prompt"] if part["type"] == "text")
            authored, execution = prompt.split("\n\nHub execution ID: ")
            assert authored == "Reply to this fixture and finish the execution." and UUID(execution)
            tools = request(endpoint, "", token, {"jsonrpc":"2.0", "id":1, "method":"tools/list"})
            assert [item["name"] for item in tools["result"]["tools"]] == ["finish_execution", "reply"]

            def tool(name, rpc_id, **args):
                return request(endpoint, "", token, {"jsonrpc":"2.0", "id":rpc_id, "method":"tools/call",
                    "params":{"name":name,"arguments":{"executionId":execution, **args}}})["result"]

            assert tool("finish_execution", 2)["isError"]
            assert not tool("reply", 3, content="fixture reply " + execution).get("isError", False)
            assert "limit" in tool("reply", 4, content="second reply must fail")["content"][0]["text"]
            for _ in range(100):
                if not tool("finish_execution", 5).get("isError", False):
                    break
                time.sleep(0.1)
            else:
                raise AssertionError("fixture reply was not delivered")
            result = {"stopReason": "end_turn"}
        else:
            raise AssertionError(req["method"])
        print(json.dumps({"jsonrpc":"2.0", "id":req["id"], "result":result}), flush=True)


def exercise(binary, root):
    home, cwd, state = (root / name for name in ("host", "workspace", "connector"))
    for path in (home, cwd, state):
        path.mkdir(mode=0o700)
    providers = {name:{"disabled":True,"probe":False} for name in ("claude","codex","copilot","omp","opencode","pi")}
    providers["fixture-acp"] = {"adapter":"acp","probe":False,"command":sys.executable,
        "args":["-B", str(Path(__file__).resolve()), "--provider"]}
    (home / "config.json").write_text(json.dumps({"listen":"127.0.0.1:0","providers":providers}))
    env = {"HOME":str(root),"TMPDIR":str(root),"PATH":os.defpath,"LANG":"C.UTF-8",
        "GIT_CONFIG_NOSYSTEM":"1","GIT_CONFIG_GLOBAL":os.devnull,"TOKIO_WORKER_THREADS":"2"}
    replies = []

    class Receiver(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            replies.append((self.path, self.headers["Idempotency-Key"], payload["body"]))
            self.send_response(201)
            self.end_headers()

        def log_message(self, *_):
            pass

    def cli(*args, extra=None):
        result = subprocess.run([binary,"--home",home,"--json",*args], env={**env, **(extra or {})},
            cwd=root, check=True, timeout=30, capture_output=True)
        return json.loads(result.stdout)

    with http.server.HTTPServer(("127.0.0.1",0), Receiver) as receiver, FixtureHost(binary, home, env) as daemon:
        thread = threading.Thread(target=receiver.serve_forever, daemon=True)
        thread.start()
        daemon.start()
        workspace = cli("workspace","create",cwd)["id"]
        config = root / "replies.json"
        config.write_text(json.dumps([{"org":"demo","connection":"github","service":"github",
            "endpoint":f"http://127.0.0.1:{receiver.server_port}","token_env":"FIXTURE_REPLY_TOKEN"}]))
        bootstrap, secret = secrets.token_hex(32), secrets.token_hex(32)
        hub = subprocess.Popen([binary.with_name("pilsner-hub"),"--database",root / "hub.db",
            "--bind","127.0.0.1:0","--github-org","demo","--reply-config",config],
            env={**env,"PILSNER_HUB_BOOTSTRAP_TOKEN":bootstrap,"PILSNER_HUB_GITHUB_SECRET":secret,
                 "FIXTURE_REPLY_TOKEN":"synthetic-reply-token"},stderr=subprocess.PIPE,text=True,cwd=root)
        try:
            with selectors.DefaultSelector() as ready:
                ready.register(hub.stderr, selectors.EVENT_READ)
                assert ready.select(timeout=30), "Hub did not start"
                announcement = hub.stderr.readline().strip()
            assert announcement.startswith("Pilsner Hub listening on 127.0.0.1:"), announcement
            origin = "http://" + announcement.split()[-1]
            request(origin,"/v1/organizations",bootstrap,{"id":"demo","title":"Fixture"})
            keys = "/v1/organizations/demo/keys"
            enrollment = request(origin,keys,bootstrap,{"scopes":["daemons:enroll"]})["token"]
            key = request(origin,keys,bootstrap,{"scopes":["configure","activity"]})["token"]
            cli("hub","connect",origin,"--name","worker","--permission","hub.execute","--allow-workspace",workspace,
                extra={"PILSNER_HUB_API_KEY":enrollment})
            def poll():
                subprocess.run([binary.with_name("pilsner-hub-connector"),"--saved","--once","--state",state,
                    "--pilsner",binary,"--pilsner-home",home,"--allow-workspace",workspace,
                    "--allow-provider","fixture-acp"],env=env,cwd=root,check=True,timeout=40)

            poll()
            yaml = f"""name: reply
on:
  github.issue_comment_created: {{filters: {{from_users: [alice]}}}}
run:
  target: {{workspace: {workspace}}}
  agent: {{provider: fixture-acp}}
  prompt: Reply to this fixture and finish the execution.
  outputs:
    github.reply: {{max: 1, required: true}}
"""
            request(origin,"/v1/organizations/demo/triggers/reply",key,yaml.encode(),method="PUT")
            executions = []
            for index in (1, 2):
                if index == 2:
                    cli("workspace", "archive", workspace)
                    assert cli("workspace", "inspect", workspace)["archived"]
                payload = json.dumps({"action":"created","repository":{"full_name":"demo/fixture"},
                    "issue":{"number":42},"sender":{"login":"alice"},"comment":{"id":index,"body":f"fixture {index}"}}).encode()
                proof = hmac.new(secret.encode(), payload, hashlib.sha256).hexdigest()
                receipt = request(origin,"/integrations/github/events","",payload,headers={"X-GitHub-Event":"issue_comment",
                    "X-GitHub-Delivery":f"fixture-{index}","X-Hub-Signature-256":"sha256="+proof})
                run, = receipt["run_ids"]
                executions.append(run)
                poll()
                detail = request(origin,f"/v1/organizations/demo/activity/runs/{run}",key)
                assert detail["status"] == "succeeded", detail
                assert not cli("workspace", "inspect", workspace)["archived"]
            first, follow = [json.loads((state / f"{run}.json").read_text()) for run in executions]
            assert follow["reuse"] and first["agent_id"] == follow["agent_id"]
            for data in (first, follow, cli("agent", "inspect", first["agent_id"]),
                         cli("logs", first["agent_id"], "--after", "0")):
                encoded = json.dumps(data)
                assert "/trigger-sessions/" not in encoded and "pilsner_hub_trigger" not in encoded
            assert len(replies) == 2 and replies[0][1] != replies[1][1]
            for (path, _, body), execution in zip(replies, executions):
                assert path == "/repos/demo/fixture/issues/42/comments" and body == "fixture reply " + execution
        finally:
            hub.terminate()
            hub.wait(timeout=15)
            hub.stderr.close()
            receiver.shutdown()
            thread.join(timeout=5)


if __name__ == "__main__":
    if sys.argv[1:] == ["--provider"]:
        provider()
    else:
        with tempfile.TemporaryDirectory(prefix="hub-reply-outputs-") as temporary:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(temporary))
        print("PASS: provider reply limits, required delivery, scoped archive recovery, and execution affinity")
