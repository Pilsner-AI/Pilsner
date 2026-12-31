#!/usr/bin/env python3
"""Qualify the experiment wire through real OpenSSH and Pilsner ssh-stdio."""
from contextlib import ExitStack, contextmanager
import json
import os
from pathlib import Path
import pwd
import select
import shlex
import socket
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from daemon_password_journey import PasswordWire
from mcp_fixture import FixtureHost

PREFIX = "workspace.experiment."


@contextmanager
def child(args, *, env, **options):
    with subprocess.Popen(args, env=env, **options) as proc:
        try:
            yield proc
        finally:
            if proc.stdin and not proc.stdin.closed:
                proc.stdin.close()
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)


def read_exact(pipe, count, deadline):
    value = bytearray()
    while len(value) < count:
        assert select.select([pipe], [], [], max(0, deadline - time.monotonic()))[0], "SSH read timed out"
        packet = os.read(pipe.fileno(), count - len(value))
        assert packet, "SSH bridge closed before replying"
        value.extend(packet)
    return value


def receive(pipe):
    end = time.monotonic() + 15
    length = int.from_bytes(read_exact(pipe, 4, end), "big")
    assert 0 < length <= 2**24, "Unexpected SSH response size"
    return json.loads(read_exact(pipe, length, end))


def rpc(channel, method, *, key=None, expected_error=None, **fields):
    key = key or str(uuid4())
    request_type = PREFIX + method + ".request"
    packet = json.dumps({"type": "session", "message": {"type": request_type, "requestId": key, **fields}}).encode()
    channel.stdin.write(len(packet).to_bytes(4, "big") + packet)
    channel.stdin.flush()
    for _ in range(20):
        response = receive(channel.stdout)["message"]
        payload = response["payload"]
        if payload.get("requestId") != key:
            continue
        if expected_error:
            assert response["type"] in ("error", "rpc_error") and expected_error in payload["error"], response
        else:
            assert response["type"] == PREFIX + method + ".response", response
        return payload
    raise AssertionError("Missing correlated SSH reply")


def unused_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def exercise(binary, root):
    home, repo = root / "destination", root / "repo"
    home.mkdir(mode=0o700)
    repo.mkdir()
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    (repo / "README.md").write_text("ssh measurement\n")
    for args in [("init", "-q"), ("add", "README.md"), ("-c", "user.name=Fixture", "-c",
                 "user.email=fixture@example.invalid", "commit", "-qm", "Fixture")]:
        subprocess.run(["git", *args], cwd=repo, env=env, check=True, timeout=5)
    password_file = root / "password"
    password_file.touch(mode=0o600)
    password_file.write_text("disposable-ssh-observer\n")
    listen = f"127.0.0.1:{unused_port()}"
    (home / "config.json").write_text(json.dumps({"listen": listen, "passwordFile": str(password_file),
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")}}))
    for name in ("host-key", "client-key"):
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", root / name],
                       env=env, check=True, timeout=5)
    ssh_port = unused_port()
    user = pwd.getpwuid(os.getuid()).pw_name
    hosts = root / "known-hosts"
    hosts.write_text(f"[127.0.0.1]:{ssh_port} " + (root / "host-key.pub").read_text())
    command = ["ssh", "-F", "/dev/null", "-T", "-o", "GlobalKnownHostsFile=/dev/null", "-o", f"UserKnownHostsFile={hosts}",
               "-o", "BatchMode=yes", "-o", "IdentitiesOnly=yes", "-o", "StrictHostKeyChecking=yes", "-o", "ForwardAgent=no",
               "-o", "ConnectTimeout=5", "-i", root / "client-key", "-p", str(ssh_port)]
    target = f"{user}@127.0.0.1"
    forced = shlex.join(["exec", str(binary), "--home", str(home), "ssh-stdio"])
    with ExitStack() as stack:
        daemon = stack.enter_context(FixtureHost(binary, home, env))
        endpoint = daemon.start()
        server_id = endpoint["serverId"]
        workspace = json.loads(subprocess.check_output([binary, "--home", home, "--json", "workspace", "create", repo],
                                                       cwd=repo, env=env, timeout=10))["id"]
        log = stack.enter_context((root / "sshd.log").open("w+"))
        sshd = stack.enter_context(child(["/usr/sbin/sshd", "-D", "-e", "-f", "/dev/null", "-h", root / "host-key",
            "-o", f"Port={ssh_port}", "-o", "ListenAddress=127.0.0.1", "-o", f"PidFile={root / 'sshd.pid'}",
            "-o", f"AuthorizedKeysFile={root / 'client-key.pub'}", "-o", "StrictModes=no", "-o", f"AllowUsers={user}",
            "-o", "PasswordAuthentication=no", "-o", "KbdInteractiveAuthentication=no", "-o", "PermitTTY=no",
            "-o", "AllowAgentForwarding=no", "-o", "X11Forwarding=no", "-o", f"ForceCommand={forced}",
            "-o", f"PermitOpen={endpoint['listen']}"], env=env, stderr=log, stdout=subprocess.DEVNULL))
        deadline = time.monotonic() + 5
        while "Server listening" not in (root / "sshd.log").read_text():
            assert sshd.poll() is None and time.monotonic() < deadline, (root / "sshd.log").read_text()
            time.sleep(.03)

        def connect():
            channel = stack.enter_context(child([*command, target, "pilsner ssh-stdio"], env=env,
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL))
            ready = receive(channel.stdout)
            assert ready["type"] == "pilsner.ssh.ready" and ready["serverInfo"]["serverId"] == server_id, ready
            assert ready["serverInfo"]["experimentLaunchReceipts"] == 1
            return channel

        channel = connect()
        definition = {"id": "exp_" + str(uuid4()), "workspaceId": workspace, "ownerId": "fixture",
                      "title": "SSH byte measurement", "objective": "Measure committed bytes", "hypothesis": "",
                      "baselineCommit": "HEAD", "targetHostId": server_id, "topology": "local",
                      "allowedPaths": ["README.md"], "allowedCommands": ["pilsner:source-bytes"], "providerAllowlist": [],
                      "budget": {"wallClockSeconds": 10, "providerBudgetCents": 0, "computeSeconds": 10,
                                 "maxAttempts": 2, "maxArtifactBytes": 65536},
                      "evaluator": {"command": "pilsner:source-bytes", "metricName": "bytes", "direction": "lowerIsBetter",
                                    "targetValue": None, "tolerance": None, "version": "v1", "protectedPaths": []},
                      "createdAt": "2026-12-29T00:00:00Z", "updatedAt": "2026-12-29T00:00:00Z"}
        rpc(channel, "create", definition={**definition, "targetHostId": "other-host"}, expected_error="destination host")
        saved = rpc(channel, "create", definition=definition)["experiment"]
        assert saved["workspaceId"] == workspace and saved["targetHostId"] == server_id
        assert rpc(channel, "list", workspaceId=workspace)["experiments"] == [saved]
        key = str(uuid4())
        launch = {"experimentId": saved["id"], "action": "launch", "targetHostId": server_id}
        rpc(channel, "control", **{**launch, "targetHostId": "stale-host"}, expected_error="destination host")
        launched = rpc(channel, "control", key=key, **launch)["run"]
        assert launched["id"] == "exprun_" + key and launched["attemptCount"] == 1
        end = time.monotonic() + 12
        while True:
            summary = rpc(channel, "inspect", experimentId=saved["id"])
            if summary["metrics"]:
                break
            assert time.monotonic() < end, summary
            time.sleep(.1)
        assert summary["metrics"][0]["value"] == "16"
        rpc(channel, "decision", runId=launched["id"], decision="keep", reason="Verified via SSH", idempotencyKey=str(uuid4()))
        channel.stdin.close()
        assert channel.wait(timeout=8) == 0

        endpoint_before = endpoint["listen"]
        endpoint = daemon.restart()
        assert endpoint["serverId"] == server_id
        reopened = connect()
        assert rpc(reopened, "control", key=key, **launch)["run"]["status"] == "kept"
        summary = rpc(reopened, "inspect", experimentId=saved["id"])
        assert len(summary["runs"]) == len(summary["attempts"]) == 1
        assert "Accepted publickey" in (root / "sshd.log").read_text()
        print("PASS genuine OpenSSH public-key stdio: host scope, 16-byte measurement, keep, restart replay", flush=True)

        # Fork a real TCP SSH forward, then check that its password-only
        # application session still has no workspace membership authority.
        if endpoint_before == endpoint["listen"]:
            forward = unused_port()
            stack.enter_context(child([*command, "-N", "-o", "ExitOnForwardFailure=yes", "-L",
                                     f"127.0.0.1:{forward}:{endpoint['listen']}", target], env=env,
                                     stderr=subprocess.DEVNULL, stdout=subprocess.DEVNULL))
            end = time.monotonic() + 5
            while True:
                try:
                    observer = stack.enter_context(PasswordWire(f"127.0.0.1:{forward}", password_file.read_text().strip()))
                    break
                except ConnectionRefusedError:
                    assert time.monotonic() < end, "SSH port forward did not open"
                    time.sleep(.05)
            forged = str(uuid4())
            observer.send(PREFIX + "control.request", requestId=forged, **launch)
            denied = observer.receive("error", forged, timeout=8)
            assert "authenticated subject" in denied["error"], denied
            print("PASS genuine SSH TCP forwarding does not confer experiment owner authority", flush=True)
        else:
            raise AssertionError("Fixed fixture listen address changed")


if __name__ == "__main__":
    assert os.environ.get("PILSNER_OFFLINE") == "1"
    with tempfile.TemporaryDirectory(prefix="ssh-experiment-") as temporary:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(temporary))
