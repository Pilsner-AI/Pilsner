#!/usr/bin/env python3
"""Deliver agent replies through the real connector and a synthetic ACP provider."""
import hashlib
from contextlib import closing
import hmac
import http.server
import json
import os
from pathlib import Path
import secrets
import selectors
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import traceback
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


def provider(implicit=False):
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

            if not implicit:
                assert tool("finish_execution", 2)["isError"]
            assert not tool("reply", 3, content="fixture reply " + execution).get("isError", False)
            if not implicit:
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


def steering_provider(root):
    def emit(**fields):
        print(json.dumps({"jsonrpc":"2.0", **fields}), flush=True)

    started, steered, release = (root / name for name in ("active-turn", "steered-turn", "release-turn"))
    endpoint = token = None
    thread, turn = "fixture-thread", "fixture-turn"
    options = (root / "native-options").exists()

    def output(execution):
        def call(name, id, **args):
            body = {"jsonrpc":"2.0","id":id,"method":"tools/call",
                "params":{"name":name,"arguments":{"executionId":execution, **args}}}
            return request(endpoint, "", token, body)["result"]
        assert not call("reply", 1, content="fixture reply " + execution).get("isError", False)
        wait_for(lambda: not call("finish_execution", 2).get("isError", False), "reply was not delivered")

    def execution(params):
        authored, id = params["input"][0]["text"].split("\n\nHub execution ID: ")
        assert authored == "Reply to this fixture and finish the execution." and UUID(id)
        return id

    def complete(parent):
        try:
            wait_for(release.exists, "parent turn was never released")
            output(parent)
            emit(method="turn/completed", params={"threadId":thread,"turn":{"id":turn,"status":"completed"}})
            (root / "provider-completed").touch()
        except Exception:
            (root / "provider-error").write_text(traceback.format_exc())

    for line in sys.stdin:
        req = json.loads(line)
        params = req.get("params", {})
        method = req["method"]
        if method == "initialized":
            continue
        if method == "initialize":
            result = {"userAgent":"codex/0.159.0"}
        elif method == "model/list":
            result = {"data":[{"id":"fixture-option-model","isDefault":True,"serviceTiers":[
                {"id":"priority","name":"Priority","description":"Synthetic speed"},
                {"id":"flex","name":"Flex","description":"Not granted to this connector"}]}]}
        elif method == "collaborationMode/list":
            result = {"data":[{"mode":"default"},{"mode":"plan"}]}
        elif method in ("thread/start", "thread/resume"):
            server = params["config"]["mcp_servers"]["pilsner_hub_trigger"]
            endpoint = server["url"]
            token = server["http_headers"]["Authorization"].removeprefix("Bearer ")
            assert endpoint.startswith("http://127.0.0.1:") and len(token) == 64
            result = {"thread":{"id":thread}}
        elif method == "turn/start":
            assert not started.exists(), "provider turn started twice instead of steering"
            if options:
                assert params["serviceTier"] == "priority", params
                assert params["collaborationMode"]["mode"] == "plan", params
                assert params["collaborationMode"]["settings"]["model"] == "fixture-option-model", params
            parent = execution(params)
            emit(id=req["id"], result={"turn":{"id":turn}})
            emit(method="turn/started", params={"threadId":thread,"turn":{"id":turn}})
            started.write_text(parent)
            threading.Thread(target=complete, args=(parent,), daemon=True).start()
            continue
        elif method == "turn/steer":
            assert params["expectedTurnId"] == turn and not steered.exists()
            child = execution(params)
            emit(id=req["id"],result={"turnId":turn})
            steered.write_text(child)
            if (root / "recover-steer").exists():
                def finish_child():
                    wait_for((root / "release-child").exists, "child execution was never released")
                    output(child)
                threading.Thread(target=finish_child, daemon=True).start()
            else:
                output(child)
            continue
        else:
            raise AssertionError(method)
        emit(id=req["id"], result=result)


def wait_for(predicate, reason):
    for _ in range(300):
        if predicate():
            return
        time.sleep(0.05)
    raise AssertionError(reason)


def exercise(binary, root, steering=False, recover=False, options=False, mapped=False, implicit=False, worktree=None,
             *, claude=None):
    home, cwd, state = (root / name for name in ("host", "workspace", "connector"))
    for path in (home, cwd, state):
        path.mkdir(mode=0o700)
    providers = {name:{"disabled":True,"probe":False} for name in ("claude","codex","copilot","omp","opencode","pi")}
    codex = steering or options
    provider_id = "codex" if codex else "fixture-acp"
    provider_args = ["--steering-provider", str(root)] if codex else ["--implicit-provider" if implicit else "--provider"]
    if options:
        (root / "native-options").touch()
    providers[provider_id] = {"adapter":"codex" if codex else "acp","probe":options,"command":sys.executable,
        "args":["-B", str(Path(__file__).resolve()), *provider_args]}
    if claude is not None:
        del providers[provider_id]
        provider_id = "claude"
        providers[provider_id] = claude
    configuration = {"listen":"127.0.0.1:0","providers":providers}
    env = {"HOME":str(root),"TMPDIR":str(root),"PATH":os.defpath,"LANG":"C.UTF-8",
        "GIT_CONFIG_NOSYSTEM":"1","GIT_CONFIG_GLOBAL":os.devnull,"TOKIO_WORKER_THREADS":"2"}
    def git(directory, *args):
        return subprocess.check_output(["git","-C",directory,*args],env=env,text=True).strip()
    if worktree:
        remote = root / "origin.git"
        wrappers = root / "forge-bin"
        wrappers.mkdir()
        for tool in ("gh", "glab", "tea"):
            command = wrappers / tool
            command.write_text("#!/bin/sh\nprintf '%s\\n' unexpected-forge-command >> \"$TMPDIR/forge-called\"\nexit 72\n")
            command.chmod(0o700)
        configuration["forge"] = {tool: str(wrappers / tool) for tool in ("gh", "glab", "tea")}
        git(cwd,"init","-b","main")
        git(cwd,"config","user.name","Fixture")
        git(cwd,"config","user.email","fixture@example.invalid")
        git(cwd,"init","--bare","-b","main",str(remote))
        git(cwd,"remote","add","origin",str(remote))
        (cwd / "fixture.txt").write_text("Pull request checkout\n")
        git(cwd,"add","fixture.txt")
        git(cwd,"commit","-m","pull request")
        pr_head = git(cwd,"rev-parse","HEAD")
        git(cwd,"push","origin","HEAD:refs/heads/main","HEAD:refs/pull/42/head")
        (cwd / "fixture.txt").write_text("Existing branch checkout\n")
        git(cwd,"commit","-am","branch")
        branch_head = git(cwd,"rev-parse","HEAD")
        git(cwd,"branch","existing")
        (cwd / "fixture.txt").write_text("Source checkout\n")
        git(cwd,"commit","-am","source")
        source_head = git(cwd,"rev-parse","HEAD")
    (home / "config.json").write_text(json.dumps(configuration))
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
            def poll_command(catalog=False, allow_worktree=True):
                command = [binary.with_name("pilsner-hub-connector"),"--saved","--catalog-only" if catalog else "--once","--state",state,
                    "--pilsner",binary,"--pilsner-home",home,"--allow-workspace",workspace,
                    "--allow-provider",provider_id]
                if options:
                    command += ["--allow-plan-mode","codex","--allow-service-tier","codex=priority"]
                if mapped:
                    command += ["--report-target-paths"]
                if worktree and allow_worktree:
                    command += ["--allow-trigger-worktrees"]
                if implicit:
                    command += ["--implicit-replies"]
                return command

            def poll(allow_worktree=True):
                subprocess.run(poll_command(allow_worktree=allow_worktree),env=env,cwd=root,check=True,
                               timeout=90 if claude else 40)

            if options:
                cli("provider","refresh","--workspace",workspace,"codex")
                subprocess.run(poll_command(catalog=True),env=env,cwd=root,check=True,timeout=40)
            else:
                poll()
            yaml = f"""name: reply
on:
  github.issue_comment_created: {{filters: {{from_users: [alice]}}}}
run:
  target: {{workspace: {workspace}}}
  agent: {{provider: {provider_id}}}
  prompt: Reply to this fixture and finish the execution.
  outputs:
    github.reply: {{max: 1, required: true}}
"""
            trigger_url = "/v1/organizations/demo/triggers/reply"
            if implicit:
                yaml = yaml.split("  outputs:\n")[0]
            if options:
                yaml = yaml.replace("agent: {provider: codex}", "agent: {provider: codex, model: fixture-option-model, options: {plan_mode: true, service_tier: priority}}")
                try:
                    request(origin,trigger_url,key,yaml.replace("service_tier: priority","service_tier: flex").encode(),method="PUT")
                except urllib.error.HTTPError as error:
                    assert error.code == 422 and "agent.options.service_tier" in error.read().decode()
                else:
                    raise AssertionError("Unpermitted speed tier was accepted")
            if mapped:
                yaml = yaml.replace("run:\n", "inputs:\n  route: {type: string, default: preferred, choices: [preferred, other]}\nrun:\n")
                yaml = yaml.replace(f"target: {{workspace: {workspace}}}", f"target: {{daemon: worker, cwd: {json.dumps(str(cwd))}}}")
                yaml = yaml.replace("agent: {provider: codex, model: fixture-option-model, options: {plan_mode: true, service_tier: priority}}",
                    "agent:\n    select: ${{ paseo.inputs.route }}\n    choices:\n"
                    "      preferred: {provider: codex, model: fixture-option-model, options: {plan_mode: true, service_tier: priority}}\n"
                    "      other: {provider: codex, model: fixture-option-model}")
                try:
                    request(origin,trigger_url,key,yaml.replace(str(cwd), str(root / "ungranted")).encode(),method="PUT")
                except urllib.error.HTTPError as error:
                    assert error.code == 422 and "run.target.cwd" in error.read().decode()
                else:
                    raise AssertionError("Ungranted path was accepted")
            if worktree:
                directives = {
                    "branch-off": "{mode: branch-off, newBranch: 'trigger-${{ paseo.execution.id }}', base: refs/heads/main}",
                    "checkout-branch": "{mode: checkout-branch, branch: existing}",
                    "checkout-pr": "{mode: checkout-pr, prNumber: 42}",
                }
                yaml = yaml.replace(f"  target: {{daemon: worker, cwd: {json.dumps(str(cwd))}}}",
                    f"  target:\n    daemon: worker\n    cwd: {json.dumps(str(cwd))}\n"
                    f"    worktree: {directives[worktree]}\n"
                    "  continuation: {mode: new}")
                yaml = yaml.replace("from_users: [alice]", "from_users: [alice], repo: demo/fixture")
                subprocess.run(poll_command(catalog=True,allow_worktree=False),env=env,cwd=root,check=True,timeout=40)
                try:
                    request(origin,trigger_url,key,yaml.encode(),method="PUT")
                except urllib.error.HTTPError as error:
                    assert error.code == 422 and "has not authorized trigger worktrees" in error.read().decode()
                else:
                    raise AssertionError("Worktree was accepted without connector permission")
                subprocess.run(poll_command(catalog=True),env=env,cwd=root,check=True,timeout=40)
            request(origin,trigger_url,key,yaml.encode(),method="PUT")
            def admit(index, *, actor="alice", repo="demo/fixture", accepted=True):
                payload = json.dumps({"action":"created","repository":{"full_name":repo},
                    "issue":{"number":42},"sender":{"login":actor},"comment":{"id":index,"body":f"fixture {index}"}}).encode()
                proof = hmac.new(secret.encode(), payload, hashlib.sha256).hexdigest()
                receipt = request(origin,"/integrations/github/events","",payload,headers={"X-GitHub-Event":"issue_comment",
                    "X-GitHub-Delivery":f"fixture-{index}","X-Hub-Signature-256":"sha256="+proof})
                if not accepted:
                    assert not receipt["run_ids"], receipt
                    return
                run, = receipt["run_ids"]
                return run

            def activity(run):
                return request(origin,f"/v1/organizations/demo/activity/runs/{run}",key)

            if options and not steering:
                if worktree:
                    admit(2,actor="other",accepted=False)
                    admit(3,repo="demo/foreign",accepted=False)
                run = admit(1)
                if worktree:
                    assert admit(1) == run
                    poll(allow_worktree=False)
                    assert activity(run)["status"] == "queued"
                    assert git(cwd,"worktree","list","--porcelain").count("worktree ") == 1
                (root / "release-turn").touch()
                poll()
                detail = activity(run)
                assert detail["status"] == "succeeded", detail
                assert [body for _, _, body in replies] == ["fixture reply " + run]
                if worktree:
                    entry = json.loads((state / f"{run}.json").read_text())
                    spawned = cli("agent", "inspect", entry["agent_id"])
                    derived = cli("workspace", "inspect", spawned["workspaceId"])
                    source = cli("workspace", "inspect", workspace)
                    assert derived["projectId"] == source["projectId"] and derived["cwd"] != str(cwd), derived
                    checkout = derived["cwd"]
                    branch, head, contents = {
                        "branch-off": ("trigger-" + run, source_head, "Source checkout\n"),
                        "checkout-branch": ("existing", branch_head, "Existing branch checkout\n"),
                        "checkout-pr": ("", pr_head, "Pull request checkout\n"),
                    }[worktree]
                    assert git(checkout,"branch","--show-current") == branch
                    assert git(checkout,"rev-parse","HEAD") == head
                    assert (Path(checkout) / "fixture.txt").read_text() == contents
                    assert git(cwd,"branch","--show-current") == "main"
                    assert git(cwd,"rev-parse","HEAD") == source_head
                    assert not (root / "forge-called").exists()
                return

            if steering:
                if recover:
                    (root / "recover-steer").touch()
                parent = admit(1)
                worker = subprocess.Popen(poll_command(),env=env,cwd=root)
                try:
                    wait_for(lambda:(root / "active-turn").exists(), "parent turn did not start")
                    child = admit(2)
                    if recover:
                        journal = state / f"{child}.json"
                        wait_for(lambda: journal.exists() and json.loads(journal.read_text()).get("message_id"),
                                 "child has no durable receipt")
                        worker.kill()
                        worker.wait(timeout=10)
                        # Simulate losing a connector acknowledgment after the daemon committed its receipt.
                        entry = json.loads(journal.read_text())
                        entry["message_id"] = None
                        journal.write_text(json.dumps(entry))
                        with sqlite3.connect(root / "hub.db") as db:
                            db.execute("UPDATE runs SET lease_until_ms=1 WHERE id=?", (child,))
                        worker = subprocess.Popen(poll_command(),env=env,cwd=root)
                        wait_for(lambda: activity(child)["attempts"] == 2, "child lease was not recovered")
                        (root / "release-child").touch()
                    wait_for(lambda:activity(child)["status"] == "succeeded", "child did not settle during parent turn")
                    assert activity(parent)["status"] == "running"
                    assert (root / "steered-turn").read_text() == child
                    assert activity(parent)["deadline_ms"] == activity(child)["deadline_ms"]
                    if recover:
                        assert worker.wait(timeout=20) == 0
                        with sqlite3.connect(root / "hub.db") as db:
                            db.execute("UPDATE runs SET lease_until_ms=1 WHERE id=?", (parent,))
                        worker = subprocess.Popen(poll_command(),env=env,cwd=root)
                        wait_for(lambda: activity(parent)["attempts"] == 2, "parent lease was not recovered")
                    (root / "release-turn").touch()
                    try:
                        assert worker.wait(timeout=20) == 0
                    except subprocess.TimeoutExpired:
                        error = root / "provider-error"
                        entry = json.loads((state / f"{parent}.json").read_text())
                        timeline = cli("logs",entry["agent_id"],"--after","0")
                        raise AssertionError((activity(parent)["status"], (root / "provider-completed").exists(), len(replies),
                            [row["kind"] for row in timeline], error.read_text() if error.exists() else "no provider diagnostic"))
                finally:
                    if worker.poll() is None:
                        worker.kill()
                        worker.wait(timeout=10)
                assert activity(parent)["status"] == "succeeded"
                assert [body for _, _, body in replies] == ["fixture reply " + child, "fixture reply " + parent]
                jobs = [json.loads((state / f"{run}.json").read_text()) for run in (parent, child)]
                assert jobs[1]["reuse"] and jobs[0]["agent_id"] == jobs[1]["agent_id"]
                return

            executions = []
            for index in (1, 2):
                if index == 2:
                    cli("workspace", "archive", workspace)
                    assert cli("workspace", "inspect", workspace)["archived"]
                run = admit(index)
                executions.append(run)
                poll()
                detail = activity(run)
                assert detail["status"] == "succeeded", detail
                identity = cli("daemon", "status")
                assert detail["session_url"].startswith(f"pilsner://h/{identity['serverId']}/agent/"), detail
                assert not cli("workspace", "inspect", workspace)["archived"]
            first, follow = [json.loads((state / f"{run}.json").read_text()) for run in executions]
            assert follow["reuse"] and first["agent_id"] == follow["agent_id"]
            with closing(sqlite3.connect((home / "data/pilsner.db").as_uri() + "?mode=ro", uri=True)) as db:
                settings, = db.execute("SELECT settings FROM agent_mcp_servers WHERE agent_id=?",
                                       (first["agent_id"],)).fetchone()
                authorization = json.loads(settings)["pilsner_hub_trigger"]["headers"]["Authorization"]
                credential = authorization.removeprefix("Bearer ")
                assert authorization.startswith("Bearer ") and len(credential) == 64
            for data in (first, follow, cli("agent", "inspect", first["agent_id"]),
                         cli("logs", first["agent_id"], "--after", "0")):
                encoded = json.dumps(data)
                assert credential not in encoded, "private trigger credential escaped"
                assert "/trigger-sessions/" not in encoded, "private trigger endpoint escaped"
                assert "pilsner_hub_trigger" not in encoded, "private trigger server escaped"
            wait_for(lambda: len(replies) == 2, "conversation replies were not delivered")
            assert replies[0][1] != replies[1][1]
            for (path, _, body), execution in zip(replies, executions):
                assert path == "/repos/demo/fixture/issues/42/comments" and body == "fixture reply " + execution
        finally:
            primary = sys.exception()
            hub.terminate()
            try:
                hub.wait(timeout=15)
            except subprocess.TimeoutExpired:
                hub.kill()
                hub.wait(timeout=10)
                if primary is None:
                    raise
                primary.add_note("Fixture Hub did not stop within 15 seconds")
            finally:
                hub.stderr.close()
                receiver.shutdown()
                thread.join(timeout=5)


if __name__ == "__main__":
    if sys.argv[1:] in (["--provider"], ["--implicit-provider"]):
        provider(sys.argv[1] == "--implicit-provider")
    elif sys.argv[1] == "--steering-provider":
        steering_provider(Path(sys.argv[2]))
    else:
        recover = sys.argv[2:] == ["--steering-recovery"]
        steering = recover or sys.argv[2:] in (["--steering"], ["--mapped-steering"])
        worktree = {
            "--worktree": "branch-off", "--checkout-branch": "checkout-branch", "--checkout-pr": "checkout-pr",
        }.get(sys.argv[2]) if len(sys.argv) > 2 else None
        mapped = worktree is not None or sys.argv[2:] in (["--named-target"], ["--mapped-steering"])
        options = mapped or sys.argv[2:] == ["--options"]
        implicit = sys.argv[2:] == ["--implicit-replies"]
        with tempfile.TemporaryDirectory(prefix="hub-reply-outputs-") as temporary:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(temporary), steering, recover, options, mapped, implicit, worktree)
        print(f"PASS: Hub {worktree} launches only in the authorized child checkout" if worktree else
              "PASS: default scoped conversation replies deliver without finish_execution" if implicit else
              "PASS: exact mapped target and named choice steer the same native Codex turn" if mapped and steering else
              "PASS: exact mapped target and named choice reach the native Codex turn" if mapped else
              "PASS: scoped options validate and reach the native Codex turn" if options else
              "PASS: live scoped steering and independent completion" if steering else
              "PASS: provider reply limits, required delivery, scoped archive recovery, and execution affinity")
