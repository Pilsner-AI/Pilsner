#!/usr/bin/env python3
"""Exercise Pilsner over a synthetic SSH replacement and a disposable real daemon."""
import json
import os
from pathlib import Path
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
import os, pathlib, shlex, sys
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
assert name in {"stream-direct", "stream-ssh"}, name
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
        "providers": {"pi": {"command": "python3", "args": [str(provider_file), str(root)]}},
    }))
    checkout = root / "workspace"
    checkout.mkdir()
    caller_home = root / "unused"
    fake_ssh = root / "fixture-ssh"
    fake_ssh.write_text(fixture)
    fake_ssh.chmod(0o700)
    env = {key: value for key, value in os.environ.items()
           if key in {"PATH", "LANG", "SYSTEMROOT", "TMPDIR"}}
    env.update(
        PILSNER_SSH_EXECUTABLE=str(fake_ssh),
        PILSNER_SSH_FIXTURE_HOME=str(home),
        PILSNER_SSH_FIXTURE_BINARY=str(binary),
        PILSNER_SSH_FIXTURE_CALLS=str(root / "calls"),
    )
    uri = "ssh://fixture-user@fixture-alias:2222?home=" + quote(str(home), safe="")

    def command(*args, remote=False):
        scope = ["--host", uri, "--home", caller_home] if remote else ["--home", home]
        return [binary, *scope, *args]

    def execute(*args, remote=False, fail=False):
        result = subprocess.run(command("--json", *args, remote=remote), env=env,
                                capture_output=True, text=True, timeout=20)
        if fail:
            assert result.returncode != 0, (args, result.stdout)
            return result.stderr
        assert result.returncode == 0, (args, result.stderr)
        return json.loads(result.stdout)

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
            (root / f"{name}.release").touch()
            assert run.wait(timeout=10) == 0, run_err.read_text()
            assert attach.wait(timeout=10) == 0, attach_err.read_text()
            assert run_out.read_text() == "First delta. Second delta.\n", run_out.read_text()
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
        finally:
            for child in children:
                if child.poll() is None:
                    child.kill()
                child.wait(timeout=5)

    with FixtureHost(binary, home, env) as host:
        local = host.start()
        assert execute("daemon", "status", remote=True)["serverId"] == local["serverId"]
        ws = execute("--key", "remote-fixture", "workspace", "create", checkout, remote=True)
        same = execute("--key", "remote-fixture", "workspace", "create", checkout, remote=True)
        assert same["id"] == ws["id"]
        assert execute("workspace", "inspect", ws["id"])["id"] == ws["id"]
        # Create an idle record only. No provider command is started.
        agent = execute("rpc", "agent.create", json.dumps({
            "workspaceId": ws["id"], "provider": "codex", "title": "SSH wait fixture",
        }))
        waited = execute("wait", "SSH wait fixture", "--timeout", "1m30s", remote=True)
        assert waited["id"] == agent["id"] and waited["workspaceId"] == ws["id"]
        assert waited["status"] == "idle" and waited["lastMessage"] is None
        assert execute("wait", "unknown agent", remote=True, fail=True)
        assert execute("rpc", "workspace.get", json.dumps({"id": "absent"}), remote=True, fail=True)
        assert execute("rpc", "status", "not-json", remote=True, fail=True)
        env["PILSNER_SSH_FIXTURE_INVALID"] = "1"
        assert "negotiate" in execute("daemon", "status", remote=True, fail=True)
        del env["PILSNER_SSH_FIXTURE_INVALID"]
        stream_journey(ws["id"], remote=False)
        stream_journey(ws["id"], remote=True)
        assert (root / "prompts").read_text().splitlines() == ["stream-direct", "stream-ssh"]
        assert not caller_home.exists()
        child_pids = {int(line) for line in (root / "calls").read_text().splitlines()}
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
        print("PASS: SSH RPC, direct and SSH CLI streams, single prompt delivery and child cleanup")
