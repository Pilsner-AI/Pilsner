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
os.execv(os.environ['PILSNER_SSH_FIXTURE_BINARY'],
         [os.environ['PILSNER_SSH_FIXTURE_BINARY'], *remote[1:]])
"""

with tempfile.TemporaryDirectory(prefix="pilsner-ssh-") as path:
    root = Path(path)
    home = root / "remote home's fixture"
    home.mkdir(mode=0o700)
    (home / "config.json").write_text('{"listen":"127.0.0.1:0"}')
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

    def execute(*args, remote=False, fail=False):
        scope = ["--host", uri, "--home", caller_home] if remote else ["--home", home]
        result = subprocess.run([binary, *scope, "--json", *args], env=env,
                                capture_output=True, text=True, timeout=20)
        if fail:
            assert result.returncode != 0, (args, result.stdout)
            return result.stderr
        assert result.returncode == 0, (args, result.stderr)
        return json.loads(result.stdout)

    started = False
    try:
        local = execute("daemon", "start")
        started = True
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
        assert not caller_home.exists()
        child_pids = {int(line) for line in (root / "calls").read_text().splitlines()}
        assert len(child_pids) >= 6
        deadline = time.monotonic() + 5
        while child_pids:
            for pid in set(child_pids):
                try:
                    os.kill(pid, 0)
                except ProcessLookupError:
                    child_pids.remove(pid)
            assert time.monotonic() < deadline, child_pids
            time.sleep(0.025)
        print("PASS: authenticated SSH RPC and waits, fixed command, receipt retry and child cleanup")
    finally:
        if started:
            execute("daemon", "stop")
            deadline = time.monotonic() + 5
            while (home / "runtime/endpoint.json").exists():
                assert time.monotonic() < deadline
                time.sleep(0.05)
