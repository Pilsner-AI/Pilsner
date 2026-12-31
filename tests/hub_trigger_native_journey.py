#!/usr/bin/env python3
"""Qualify scoped native launch settings and busy steering with local provider processes."""
import json
import os
from pathlib import Path
import secrets
import selectors
import subprocess
import sys
import tempfile
import urllib.error

from hub_trigger_outputs_journey import request, wait_for
from mcp_fixture import FixtureHost


APPROVALS = {
    "codex": {"approval_policy": "never", "sandbox_mode": "read-only", "web_search": "disabled"},
    "claude": {"disallowedTools": ["Bash", "Edit", "Write"],
               "sandbox": {"enabled": True, "failIfUnavailable": True, "allowUnsandboxedCommands": False}},
    "opencode": {"permission": {"read": "allow", "glob": "allow", "edit": "deny", "bash": "deny"}},
}


def emit(value):
    print(json.dumps(value), flush=True)


def read():
    return json.loads(sys.stdin.readline())


def native_provider(adapter, root, args):
    if adapter == "opencode" and args == ["--version"]:
        print("1.19.6")
        return

    def capture(prompt):
        assert prompt.startswith("Review fixture ") and "Hub execution ID" not in prompt
        log = root / "native-prompts"
        with log.open("a") as file:
            print(prompt, file=file)

    if adapter == "codex":
        assert args == ["app-server"], args
        for line in sys.stdin:
            call = json.loads(line)
            method, params = call["method"], call.get("params", {})
            if method == "initialized":
                continue
            if method == "initialize":
                result = {"userAgent": "codex/0.159.0"}
            elif method in ("thread/start", "thread/resume"):
                assert params["approvalPolicy"] == "never" and params["sandbox"] == "read-only", params
                assert params["config"]["web_search"] == "disabled", params
                result = {"thread": {"id": "fixture-thread"}}
            elif method == "turn/start":
                assert params["approvalPolicy"] == "never" and params["sandboxPolicy"] == {"type": "readOnly"}, params
                capture(params["input"][0]["text"])
                result = {"turn": {"id": "fixture-turn"}}
            else:
                raise AssertionError(call)
            emit({"jsonrpc": "2.0", "id": call["id"], "result": result})
            if method == "turn/start":
                emit({"jsonrpc": "2.0", "method": "turn/completed",
                      "params": {"threadId": "fixture-thread", "turn": {"id": "fixture-turn", "status": "completed"}}})
    elif adapter == "claude":
        assert args[args.index("--disallowedTools") + 1] == "Bash,Edit,Write", args
        assert json.loads(args[args.index("--settings") + 1]) == {"sandbox": APPROVALS["claude"]["sandbox"]}, args
        message = read()
        if message["type"] == "control_request":
            assert message["request"]["subtype"] == "initialize"
            emit({"type": "control_response", "response": {"subtype": "success",
                  "request_id": message["request_id"], "response": {}}})
            message = read()
        capture(message["message"]["content"][0]["text"])
        emit({"type": "system", "subtype": "init", "session_id": "fixture-claude"})
        emit({"type": "result", "subtype": "success"})
    else:
        assert adapter == "opencode" and args[:3] == ["run", "--format", "json"], args
        assert json.loads(os.environ["OPENCODE_PERMISSION"]) == {
            "*": "deny", **APPROVALS["opencode"]["permission"],
        }
        capture(args[args.index("--") + 1])
        emit({"type": "step_start", "sessionID": "fixture-opencode"})
        emit({"type": "step_finish", "sessionID": "fixture-opencode"})


def steering_provider(adapter, root, args):
    assert args == ["--mode", "rpc" if adapter == "pi" else "rpc-ui"], args
    state = read()
    assert state["type"] == "get_state"
    emit({"type": "response", "id": state["id"], "command": "get_state", "success": True,
          "data": {"sessionFile": str(root / "transcript.jsonl")}})
    prompt = read()
    assert prompt["type"] == "prompt" and prompt["message"] == "Review fixture parent", prompt
    emit({"type": "response", "id": prompt["id"], "command": "prompt", "success": True})
    (root / "active").touch()
    steer = read()
    assert steer["type"] == "steer" and steer["message"] == "Review fixture child", steer
    reject = (root / "reject").exists()
    emit({"type": "response", "id": steer["id"], "command": "steer", "success": not reject})
    (root / "steered").touch()
    wait_for((root / "complete").exists, "test did not release the active native turn")
    emit({"type": "agent_end", "messages": [{"role": "assistant", "stopReason": "stop"}]})
    for line in sys.stdin:
        stats = json.loads(line)
        assert stats["type"] == "get_session_stats", stats
        emit({"type": "response", "id": stats["id"], "command": "get_session_stats", "success": True, "data": {}})
        break


def exercise(binary, root, adapter, *, reject=False):
    home, cwd, state = (root / name for name in ("host", "workspace", "connector"))
    for path in (home, cwd, state):
        path.mkdir(mode=0o700)
    if reject:
        (root / "reject").touch()
    provider_id = "fixture-" + adapter
    providers = {name: {"disabled": True, "probe": False}
                 for name in ("claude", "codex", "copilot", "omp", "opencode", "pi", "muse")}
    providers[provider_id] = {"adapter": adapter, "probe": False, "command": sys.executable,
                              "args": ["-B", str(Path(__file__).resolve()), "--provider", adapter, str(root)]}
    (home / "config.json").write_text(json.dumps({"listen": "127.0.0.1:0", "providers": providers}))
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}

    def cli(*args, extra=None, check=True):
        result = subprocess.run([binary, "--home", home, "--json", *args], env={**env, **(extra or {})},
                                cwd=root, check=False, timeout=30, capture_output=True)
        if not check:
            return result
        assert result.returncode == 0, (args, result.stdout, result.stderr)
        return json.loads(result.stdout)

    approval = APPROVALS.get(adapter)
    grants = root / "approvals.json"
    if approval:
        grants.write_text(json.dumps({provider_id: [approval]}))
    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
        workspace = cli("workspace", "create", cwd)["id"]
        bootstrap = secrets.token_hex(32)
        hub = subprocess.Popen([binary.with_name("pilsner-hub"), "--database", root / "hub.db",
                                "--bind", "127.0.0.1:0"],
                               env={**env, "PILSNER_HUB_BOOTSTRAP_TOKEN": bootstrap},
                               stderr=subprocess.PIPE, text=True, cwd=root)
        try:
            with selectors.DefaultSelector() as ready:
                ready.register(hub.stderr, selectors.EVENT_READ)
                assert ready.select(timeout=30), "Hub did not start"
                announcement = hub.stderr.readline().strip()
            assert announcement.startswith("Pilsner Hub listening on 127.0.0.1:"), announcement
            origin = "http://" + announcement.split()[-1]
            request(origin, "/v1/organizations", bootstrap, {"id": "demo", "title": "Fixture"})
            base = "/v1/organizations/demo"
            enroll = request(origin, base + "/keys", bootstrap, {"scopes": ["daemons:enroll"]})["token"]
            key = request(origin, base + "/keys", bootstrap, {"scopes": ["activity", "configure", "dispatch"]})["token"]
            cli("hub", "connect", origin, "--name", "worker", "--permission", "hub.execute",
                "--allow-workspace", workspace, extra={"PILSNER_HUB_API_KEY": enroll})

            def connector(*flags, grant=True):
                command = [binary.with_name("pilsner-hub-connector"), "--saved", "--state", state,
                           "--pilsner", binary, "--pilsner-home", home, "--allow-workspace", workspace,
                           "--allow-provider", provider_id, *flags]
                if grant:
                    command += (["--native-approval-grants", grants] if approval
                                else ["--allow-busy-steering", provider_id])
                return command

            def poll(*flags, grant=True, expect=0):
                result = subprocess.run(connector(*flags, grant=grant), env=env, cwd=root,
                                        timeout=35, capture_output=True)
                assert (result.returncode == 0) == (expect == 0), (result.stdout, result.stderr)

            trigger = base + "/triggers/check"
            yaml = f"""name: check
on:
  manual.run: {{}}
inputs:
  marker: {{type: string, required: true}}
run:
  target: {{workspace: {workspace}}}
  agent: {{provider: {provider_id}{f', options: {json.dumps(approval)}' if approval else ''}}}
  continuation: {{mode: key, key: fixture}}
  prompt: Review fixture ${{{{ paseo.inputs.marker }}}}
"""
            if approval:
                poll("--catalog-only", grant=False)
                try:
                    request(origin, trigger, key, yaml.encode(), method="PUT")
                except urllib.error.HTTPError as error:
                    assert error.code == 422 and "run.agent.options" in error.read().decode(), error
                else:
                    raise AssertionError("Hub accepted approval settings without a local grant")
            poll("--catalog-only")
            request(origin, trigger, key, yaml.encode(), method="PUT")

            def admit(marker):
                response = request(origin, trigger + "/dispatch", key,
                                   {"delivery_key": marker, "inputs": {"marker": marker}})
                run, = response["run_ids"]
                return run

            def activity(run):
                return request(origin, base + "/activity/runs/" + run, key)

            if approval:
                for marker in ("first", "second"):
                    run = admit(marker)
                    poll("--once")
                    assert activity(run)["status"] == "succeeded", (activity(run), daemon.log.read_text())
                    entry = json.loads((state / f"{run}.json").read_text())
                    assert cli("agent", "inspect", entry["agent_id"])["providerOptions"] == approval
                    if marker == "first":
                        first_agent = entry["agent_id"]
                    else:
                        assert first_agent == entry["agent_id"] and entry["reuse"]
                assert (root / "native-prompts").read_text().splitlines() == ["Review fixture first", "Review fixture second"]
            else:
                parent = admit("parent")
                with subprocess.Popen(connector("--once"), env=env, cwd=root, stdout=subprocess.PIPE,
                                      stderr=subprocess.PIPE) as worker:
                    try:
                        wait_for((root / "active").exists, "native turn did not become active")
                        child = admit("child")
                        wait_for((root / "steered").exists, "native provider did not accept steering")
                        assert activity(parent)["status"] == "running"
                        assert activity(child)["deadline_ms"] == activity(parent)["deadline_ms"]
                        if reject:
                            wait_for(lambda: activity(child)["status"] == "interrupted", "rejection should stop the child")
                        (root / "complete").touch()
                        out, err = worker.communicate(timeout=30)
                        assert worker.returncode == 0, (out, err)
                        assert activity(parent)["status"] == "succeeded", activity(parent)
                        expected = "interrupted" if reject else "succeeded"
                        assert activity(child)["status"] == expected, (activity(child), daemon.log.read_text())
                        jobs = [json.loads((state / f"{run}.json").read_text()) for run in (parent, child)]
                        assert jobs[1]["reuse"] and jobs[1]["agent_id"] == jobs[0]["agent_id"]
                        events = cli("logs", jobs[0]["agent_id"], "--after", "0")
                        messages = [e["data"] for e in events if e["kind"] == "user_message"]
                        if reject:
                            assert len(messages) == 1, messages
                            assert jobs[1]["message_id"] is None
                            pending = cli("queue", "list", jobs[0]["agent_id"])
                            assert pending == [], (pending, daemon.log.read_text())
                        else:
                            assert len(messages) == 2 and messages[1]["steered"], messages
                            assert messages[0]["turnId"] == messages[1]["turnId"]
                    finally:
                        if worker.poll() is None:
                            worker.kill()
                            worker.wait(timeout=30)
        finally:
            if hub.poll() is None:
                hub.terminate()
                hub.wait(timeout=30)


if __name__ == "__main__":
    if sys.argv[1] == "--provider":
        adapter, root, *args = sys.argv[2:]
        if adapter in APPROVALS:
            native_provider(adapter, Path(root), args)
        else:
            steering_provider(adapter, Path(root), args)
    else:
        binary = Path(sys.argv[1]).resolve()
        for case in sys.argv[2:] or [*APPROVALS, "pi", "omp", "pi-reject"]:
            adapter, _, scenario = case.partition("-")
            with tempfile.TemporaryDirectory(prefix=f"hub-native-{case}-") as root:
                exercise(binary, Path(root), adapter, reject=scenario == "reject")
                print(f"{case}: passed", flush=True)
