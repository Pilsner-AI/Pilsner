#!/usr/bin/env python3
"""Exercise Pilsner over a synthetic SSH replacement and a disposable real daemon."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
from urllib.parse import quote

from mcp_fixture import FixtureHost

# A host init process can hide CLI cleanup bugs by reaping orphaned SSH
# children. Adopt them in this test process, as in the standalone container.
if sys.platform == "linux":
    import ctypes
    set_child_subreaper = 36
    if ctypes.CDLL(None, use_errno=True).prctl(set_child_subreaper, 1, 0, 0, 0) != 0:
        raise OSError(ctypes.get_errno(), "could not enable child cleanup checks")

binary = Path(sys.argv[1]).resolve()
fixture = """#!/usr/bin/python3
import json, os, pathlib, shlex, sys
args = sys.argv[1:]
assert '-T' in args and '-W' not in args
assert 'BatchMode=yes' in args and 'StrictHostKeyChecking=yes' in args
assert 'ClearAllForwardings=yes' in args and 'ForwardAgent=no' in args
assert 'PILSNER_PASSWORD' not in os.environ
assert args[-5:-2] == ['-p', '2222', '--'], args
assert args[-2] == 'fixture-user@fixture-alias'
remote = shlex.split(args[-1])
assert remote == ['pilsner', '--home', os.environ['PILSNER_SSH_FIXTURE_HOME'], 'ssh-stdio']
with open(os.environ['PILSNER_SSH_FIXTURE_CALLS'],'a') as output:
    output.write(str(os.getpid())+'\\n')
if os.environ.get("PILSNER_SSH_FIXTURE_INVALID"):
    sys.stdout.buffer.write((2).to_bytes(4, "big") + b"{}")
    sys.stdout.buffer.flush()
    sys.stdin.buffer.read()
    sys.exit(0)
if (legacy_detach := os.environ.get("PILSNER_SSH_FIXTURE_DETACH_LEGACY")):
    ready = {"type":"pilsner.ssh.ready","version":1,
             "serverInfo":{"status":"server_info","serverId":"older-detach",
                           "features":{"agentDetach":legacy_detach == "bridge"}}}
    if legacy_detach == "host":
        ready["agentDetach"] = 1
    body = json.dumps(ready).encode()
    sys.stdout.buffer.write(len(body).to_bytes(4, "big") + body)
    sys.stdout.buffer.flush()
    request = sys.stdin.buffer.read()
    with open(os.environ["PILSNER_SSH_FIXTURE_DETACH_PROOF"], "wb") as proof:
        proof.write(request if request else b"closed-without-request")
    assert request == b""
    sys.exit(0)
if os.environ.get("PILSNER_SSH_FIXTURE_LEGACY"):
    def write(value):
        body = json.dumps(value).encode()
        sys.stdout.buffer.write(len(body).to_bytes(4, "big") + body)
        sys.stdout.buffer.flush()
    write({"type": "pilsner.ssh.ready", "version": 1,
           "serverInfo": {"status": "server_info", "serverId": "older-bridge"}})
    size = int.from_bytes(sys.stdin.buffer.read(4), "big")
    assert 0 < size <= 4096
    request = json.loads(sys.stdin.buffer.read(size))["message"]
    assert request["type"] == "pilsner.request" and request["action"] == "status"
    write({"type": "session", "message": {"type": "pilsner.response", "payload": {
        "requestId": request["requestId"], "result": {"serverId": "older-bridge"}}}})
    assert sys.stdin.buffer.read() == b""
    sys.exit(0)
os.execv(os.environ['PILSNER_SSH_FIXTURE_BINARY'],
         [os.environ['PILSNER_SSH_FIXTURE_BINARY'], *remote[1:]])
"""

# Pi waits after its first delta so attach sees both replayed and live output.
provider = r"""import json, pathlib, sys, time
root = pathlib.Path(sys.argv[1])
def read():
    return json.loads(sys.stdin.readline())
def send(value):
    print(json.dumps(value), flush=True)
def reply(request, data=None):
    send({"type":"response","id":request["id"],"command":request["type"],
          "success":True,"data":data or {}})
def delta(text):
    send({"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":text}})
state = read()
assert state["type"] == "get_state"
reply(state, {"sessionFile":str(root / "synthetic-session.jsonl")})
prompt = read()
assert prompt["type"] == "prompt"
name = prompt["message"]
assert name in {"stream-direct", "stream-ssh", "scheduled-ssh", "detach-child", "detach-foreign"}, name
with (root / "prompts").open("a") as log:
    log.write(name + "\n")
reply(prompt)
delta("First delta. ")
deadline = time.monotonic() + 15
while not (root / (name + ".release")).exists():
    assert time.monotonic() < deadline, name
    time.sleep(0.025)
delta("Second delta.")
send({"type":"agent_end","messages":[{"role":"assistant","stopReason":"stop"}]})
"""

with tempfile.TemporaryDirectory(prefix="pilsner-ssh-") as path:
    root = Path(path)
    home = root / "remote home's fixture"
    home.mkdir(mode=0o700)
    provider_file = root / "fixture-pi.py"
    provider_file.write_text(provider)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"pi": {"command": "python3", "args": [str(provider_file), str(root)],
                               "models": [{"id":"fixture"}]}},
    }))
    checkout = root / "workspace"
    checkout.mkdir()
    caller_home = root / "unused"
    fake_ssh = root / "fixture-ssh"
    fake_ssh.write_text(fixture)
    fake_ssh.chmod(0o700)
    calls = root / "calls"
    env = {key: value for key, value in os.environ.items()
           if key in {"PATH", "LANG", "SYSTEMROOT", "TMPDIR"}}
    env.update(
        PILSNER_SSH_EXECUTABLE=str(fake_ssh),
        PILSNER_SSH_FIXTURE_HOME=str(home),
        PILSNER_SSH_FIXTURE_BINARY=str(binary),
        PILSNER_SSH_FIXTURE_CALLS=str(calls),
        PILSNER_SSH_FIXTURE_DETACH_PROOF=str(root / "detach-proof"),
    )
    uri = "ssh://fixture-user@fixture-alias:2222?home=" + quote(str(home), safe="")

    def command(*args, remote=False):
        scope = ["--host", uri, "--home", caller_home] if remote else ["--home", home]
        return [binary, *scope, *args]

    def bridge_log_size():
        try:
            return calls.stat().st_size
        except FileNotFoundError:
            return 0
        except OSError:
            return None

    def execute(*args, remote=False, fail=False, scope=None, phase=None):
        phase = phase or ("ssh-command" if remote else "local-command")
        before = bridge_log_size() if remote else None
        started = time.monotonic()

        def diagnostic(outcome, stdout, stderr):
            after = bridge_log_size() if remote else None
            bridge = "not-applicable" if not remote else "unknown"
            if before is not None and after is not None:
                bridge = "fixture-entered" if after > before else "not-observed"
            output = "none"
            if stdout:
                try:
                    json.loads(stdout)
                except (ValueError, RecursionError):
                    output = "partial-or-invalid"
                else:
                    # Schedule replies are printed before the SSH close; the
                    # process or inherited output pipes may still be open.
                    output = "json-reply-observed"
            return (f"phase={phase} outcome={outcome} elapsed={time.monotonic() - started:.2f}s "
                    f"bridge={bridge} stdout={output} stderr={'present' if stderr else 'none'}")

        try:
            result = subprocess.run(command("--json", *args, remote=remote), env={**env, **(scope or {})},
                                    capture_output=True, text=True, timeout=20)
        except subprocess.TimeoutExpired as error:
            raise AssertionError(diagnostic("timeout", error.stdout, error.stderr)) from None
        if fail:
            assert result.returncode != 0, diagnostic("unexpected-success", result.stdout, result.stderr)
            return result.stderr
        assert result.returncode == 0, diagnostic(f"exit-{result.returncode}", result.stdout, result.stderr)
        try:
            return json.loads(result.stdout)
        except (ValueError, RecursionError):
            raise AssertionError(diagnostic("invalid-reply", result.stdout, result.stderr)) from None

    def await_output(path, needle, process):
        deadline = time.monotonic() + 8
        while True:
            text = path.read_text()
            if needle in text:
                return text
            assert process.poll() is None and time.monotonic() < deadline, (needle, text)
            time.sleep(0.025)

    def stream_journey(workspace, remote):
        name = "stream-ssh" if remote else "stream-direct"
        outputs = [root / f"{name}.{suffix}" for suffix in
                   ("run.out", "run.err", "attach.out", "attach.err")]
        run_out, run_err, attach_out, attach_err = outputs
        for output in outputs:
            output.touch()
        children = []
        try:
            with run_out.open("w") as out, run_err.open("w") as err:
                run = subprocess.Popen(command("run", "--workspace", workspace, "--provider",
                                               "pi", name, remote=remote),
                                       env=env, stdout=out, stderr=err)
            children.append(run)
            started = await_output(run_err, "agent: agt_", run)
            agent = next(line.removeprefix("agent: ").strip() for line in started.splitlines()
                         if line.startswith("agent: agt_"))
            await_output(run_out, "First delta. ", run)
            with attach_out.open("w") as out, attach_err.open("w") as err:
                attach = subprocess.Popen(command("--json", "attach", agent, remote=remote),
                                          env=env, stdout=out, stderr=err)
            children.append(attach)
            await_output(attach_out, "First delta. ", attach)
            if remote:
                follow_out, follow_err = root / "follow.out", root / "follow.err"
                with follow_out.open("w") as out, follow_err.open("w") as err:
                    follow = subprocess.Popen(command("--json", "logs", agent, "--follow",
                                                      "--tail", "1", "--filter", "assistant-message",
                                                      remote=True), env=env, stdout=out, stderr=err)
                children.append(follow)
                await_output(follow_out, "First delta. ", follow)
            (root / f"{name}.release").touch()
            assert run.wait(timeout=10) == 0, run_err.read_text()
            assert attach.wait(timeout=10) == 0, attach_err.read_text()
            assert run_out.read_text() == "First delta. Second delta.\n", run_out.read_text()
            if remote:
                await_output(follow_out, "Second delta.", follow)
                follow.send_signal(signal.SIGINT)
                assert follow.wait(timeout=8) == 0, follow_err.read_text()
                assert [json.loads(line)["text"] for line in follow_out.read_text().splitlines()] == [
                    "First delta. ", "Second delta."]
            rows = [json.loads(line) for line in attach_out.read_text().splitlines()]
            seqs = [row["seq"] for row in rows]
            assert seqs == sorted(set(seqs)), seqs
            assert [row["data"]["text"] for row in rows if row["kind"] == "text_delta"] == [
                "First delta. ", "Second delta.",
            ], rows
            assert [row["data"]["text"] for row in rows if row["kind"] == "user_message"] == [
                name,
            ], rows
            assert sum(row["kind"] == "completed" for row in rows) == 1, rows
            logged = execute("logs", agent)
            assert sum(row["kind"] == "user_message" for row in logged) == 1, logged
            projected = execute("logs", agent, "--tail", "1", "--filter", "user-message", remote=remote)
            assert projected["agentId"] == agent and projected["items"][0]["text"] == name
        finally:
            for child in children:
                if child.poll() is None:
                    child.kill()
                child.wait(timeout=5)

    def schedule_journey():
        def schedule(*args, key=None, fail=False):
            options = ["--key", key] if key is not None else []
            return execute(*options, "schedule", *args, remote=True, fail=fail,
                           phase=f"schedule.{args[0]}")

        # Never depend on a near-term cron tick. Only the explicit run may dispatch.
        from datetime import datetime, timezone
        month = (datetime.now(timezone.utc).month + 5) % 12 + 1
        create = ("create", "original", "--cron", f"0 5 1 {month} *", "--timezone", "UTC",
                  "--provider", "pi", "--expires-in", "1d", "--no-archive-on-finish")
        assert "--cwd" in schedule(*create, fail=True)
        assert "multiple workspaces" in schedule(*create, "--cwd", checkout, fail=True)
        assert schedule("ls") == []
        source = root / "schedule source"
        source.mkdir()
        execute("workspace", "create", source, remote=True)
        create = (*create, "--cwd", source)
        created = schedule(*create, key="ssh-create")
        assert schedule(*create, key="ssh-create") == created
        job = created["id"]
        assert schedule("ls") == [created]
        assert schedule("pause", job)["status"] == "paused"
        updated = schedule("update", job, "--prompt", "scheduled-ssh")
        assert updated["prompt"] == "scheduled-ssh" and updated["status"] == "paused"
        assert schedule("inspect", job) == execute("schedule", "inspect", job)
        assert schedule("logs", job) == []
        (root / "scheduled-ssh.release").touch()
        result = schedule("run-once", job, key="ssh-dispatch")
        assert result["status"] == "paused" and result["lastRunAt"]
        assert schedule("run-once", job, key="ssh-dispatch") == result
        logs = schedule("logs", job)
        assert len(logs) == 1 and logs[0]["status"] == "succeeded", logs
        assert schedule("resume", job)["status"] == "active"
        assert schedule("delete", job) == {"id": job, "status": "deleted"}
        assert schedule("ls") == []

    with FixtureHost(binary, home, env) as host:
        local = host.start()
        assert execute("daemon", "status", remote=True)["serverId"] == local["serverId"]
        ws = execute("--key", "remote-fixture", "workspace", "create", checkout, remote=True)
        same = execute("--key", "remote-fixture", "workspace", "create", checkout, remote=True)
        assert same["id"] == ws["id"]
        assert execute("workspace", "inspect", ws["id"])["id"] == ws["id"]
        assert execute("workspace", "ls", remote=True) == execute("workspace", "ls")
        assert execute("schedule", "ls", remote=True) == []
        assert execute("usage", "ls", remote=True) == execute("usage", "ls")
        explicit = execute("workspace", "create", "--isolation", "local", "--path", checkout,
                           "--title", "Remote background", "--background", remote=True)
        assert explicit["background"] and explicit["name"] == "Remote background"
        assert len(execute("workspace", "ls", "--background", remote=True)) == 2
        # Create an idle record only. No provider command is started.
        agent = execute("rpc", "agent.create", json.dumps({
            "workspaceId": ws["id"], "provider": "codex", "title": "SSH wait fixture",
        }))
        waited = execute("wait", "SSH wait fixture", "--timeout", "1m30s", remote=True)
        assert [row["id"] for row in execute("ls", remote=True)] == [agent["id"]]
        assert waited["id"] == agent["id"] and waited["workspaceId"] == ws["id"]
        assert waited["status"] == "idle" and waited["lastMessage"] is None
        assert execute("wait", "unknown agent", remote=True, fail=True)
        assert execute("rpc", "workspace.get", json.dumps({"id": "absent"}), remote=True, fail=True)
        assert execute("rpc", "status", "not-json", remote=True, fail=True)
        env["PILSNER_SSH_FIXTURE_INVALID"] = "1"
        assert "negotiate" in execute("daemon", "status", remote=True, fail=True)
        del env["PILSNER_SSH_FIXTURE_INVALID"]
        env["PILSNER_SSH_FIXTURE_LEGACY"] = "1"
        assert execute("daemon", "status", remote=True)["serverId"] == "older-bridge"
        del env["PILSNER_SSH_FIXTURE_LEGACY"]
        for missing, diagnostic in [("bridge", "SSH bridge"), ("host", "does not support removing")]:
            proof = root / "detach-proof"
            proof.unlink(missing_ok=True)
            env["PILSNER_SSH_FIXTURE_DETACH_LEGACY"] = missing
            assert diagnostic in execute("agent", "detach", agent["id"], remote=True, fail=True)
            assert proof.read_bytes() == b"closed-without-request"
            del env["PILSNER_SSH_FIXTURE_DETACH_LEGACY"]
        for workspace_id, prompt in [(ws["id"], "detach-child"), (explicit["workspaceId"], "detach-foreign")]:
            parent = execute("rpc", "agent.create", json.dumps({
                "workspaceId": workspace_id, "provider":"pi", "title":"Parent fixture",
            }))
            value = execute("rpc", "mcp.agent.create", json.dumps({
                "agent":parent["id"], "workspace":workspace_id,
                "args":{"provider":"pi/fixture","title":"Child fixture","initialPrompt":prompt,
                        "notifyOnFinish":False},
            }))
            assert value["parentAgentId"] == parent["id"]
            (root / (prompt + ".release")).touch()
            assert execute("wait", value["agentId"])["status"] == "idle"
            if workspace_id == ws["id"]:
                child = value["agentId"]
            else:
                foreign, foreign_owner = value["agentId"], parent["id"]
        scope = {"PILSNER_WORKSPACE_ID":ws["id"], "PILSNER_AGENT_SERVER_ID":local["serverId"]}
        assert "different host" in execute("detach", child, remote=True, fail=True,
                                          scope={**scope, "PILSNER_AGENT_SERVER_ID":"wrong-host"})
        assert "cannot verify" in execute("detach", child, remote=True, fail=True,
                                           scope={"PILSNER_WORKSPACE_ID":ws["id"]})
        assert "not found" in execute("detach", foreign, remote=True, fail=True, scope=scope).lower()
        for _ in range(2):
            assert execute("detach", child[:-5], remote=True, scope=scope) == {
                "agentId":child,"status":"detached",
            }
        assert execute("agent", "inspect", child)["parentId"] is None
        assert execute("agent", "inspect", child)["status"] == "idle"
        assert execute("agent", "inspect", foreign)["parentId"] == foreign_owner
        print("PASS: SSH detach negotiates daemon and bridge capabilities, preserves out-of-scope relationships")
        stream_journey(ws["id"], remote=False)
        stream_journey(ws["id"], remote=True)
        schedule_journey()
        assert (root / "prompts").read_text().splitlines() == [
            "detach-child", "detach-foreign", "stream-direct", "stream-ssh", "scheduled-ssh"]
        assert not caller_home.exists()
        child_pids = {int(line) for line in calls.read_text().splitlines()}
        assert len(child_pids) >= 10
        deadline = time.monotonic() + 5
        while child_pids:
            for pid in set(child_pids):
                try:
                    os.kill(pid, 0)
                except ProcessLookupError:
                    child_pids.remove(pid)
            assert time.monotonic() < deadline, child_pids
            time.sleep(0.025)
        print("PASS: SSH RPC, directory, usage, logs, streams, schedule replay and child cleanup")
