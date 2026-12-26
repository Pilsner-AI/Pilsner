#!/usr/bin/env python3
"""Validate the frozen execution envelopes against isolated Rust Hub and host services."""
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import time
from urllib.request import Request, urlopen

from hub_login_journey import await_hub_address, child, request
from mcp_fixture import FixtureHost


def provider():
    thread = "hub-wire-fixture"
    turn = "fixture-turn"
    def emit(**frame):
        print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)
    for line in sys.stdin:
        message = json.loads(line)
        method = message["method"]
        if method == "initialize":
            emit(id=message["id"], result={"userAgent": "codex/0.159.0"})
        elif method == "initialized":
            pass
        elif method in ("thread/start", "thread/resume"):
            emit(id=message["id"], result={"thread": {"id": thread}})
        elif method == "turn/start":
            emit(id=message["id"], result={"turn": {"id": turn}})
            emit(method="turn/started", params={"threadId": thread, "turn": {"id": turn}})
            emit(method="item/agentMessage/delta", params={
                "threadId": thread, "turnId": turn, "itemId": "reply", "delta": "Fixture Hub response",
            })
        elif method == "turn/interrupt":
            emit(id=message["id"], result={})
            emit(method="turn/completed", params={"threadId": thread, "turn": {"id": turn, "status": "interrupted"}})
        else:
            raise AssertionError(method)


def exercise(binary, node, deps, older, current, root, renewal=False):
    home, cwd = root / "home", root / "repo"
    home.mkdir(mode=0o700)
    cwd.mkdir()
    here = str(Path(__file__).resolve())
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True, "probe": False} for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {"command": sys.executable, "args": ["-B", here, "--provider"], "probe": False},
        },
    }))
    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    bootstrap = secrets.token_hex(32)
    deadline = time.monotonic() + 110
    credentials = [bootstrap]

    def cli(*args, **extra):
        proc = subprocess.run([binary, "--home", home, "--json", *args], env={**env, **extra},
                              cwd=cwd, capture_output=True, text=True, timeout=25)
        assert proc.returncode == 0, "Fixture CLI failed: " + " ".join(args[:2])
        return json.loads(proc.stdout)

    with FixtureHost(binary, home, env) as host, child(
        [binary.with_name("pilsner-hub"), "--database", root / "hub.sqlite", "--bind", "127.0.0.1:0"],
        root, {**env, "PILSNER_HUB_BOOTSTRAP_TOKEN": bootstrap}, credentials,
    ) as hub:
        listen = host.start()["listen"]
        local_token = (home / "runtime/local-credential").read_text().strip()
        workspace = cli("workspace", "create", cwd)["id"]
        origin = "http://" + await_hub_address(hub, deadline, credentials)
        org = "/v1/organizations/demo"
        request(origin, "/v1/organizations", bootstrap, {"id": "demo", "title": "Execution fixture"}, deadline, expected=201)
        enroll = request(origin, org + "/keys", bootstrap, {"scopes": ["daemons:enroll"]}, deadline, expected=201)["token"]
        credentials.extend([enroll, local_token])
        cli("hub", "connect", origin, "--name", "worker", "--permission", "hub.execute",
            "--allow-workspace", workspace, PILSNER_HUB_API_KEY=enroll)
        worker = json.loads((home / "hub-worker.json").read_text())
        credentials.append(worker["token"])
        path = org + "/triggers/fixture"
        config = f"name: fixture\non:\n  manual.run: {{}}\nrun:\n  target: {{ workspace: {workspace} }}\n  agent: {{ provider: codex }}\n  prompt: Run the synthetic job.\n"
        with urlopen(Request(origin + path, method="PUT", data=config.encode(), headers={
            "Authorization": "Bearer " + bootstrap, "If-Match": "0", "Content-Type": "application/yaml",
        }), timeout=5) as response:
            assert response.status == 200
        script = "hub_execution_lease_renewal.mjs" if renewal else "hub_execution_wire_codec.mjs"
        pins = [] if renewal else [older, current]
        subprocess.run([node, Path(__file__).with_name(script),
                        deps, *pins, listen, origin, str(cwd), workspace, worker["id"]],
                       env={**env, "FIXTURE_HUB_TOKEN": bootstrap, "FIXTURE_WORKER_TOKEN": worker["token"],
                            "FIXTURE_DAEMON_TOKEN": local_token}, check=True, timeout=150)


if __name__ == "__main__":
    if sys.argv[1:] == ["--provider", "app-server"]:
        provider()
    elif sys.argv[1:2] == ["--renewal"]:
        assert len(sys.argv) == 5
        with tempfile.TemporaryDirectory(prefix="hub-execution-renewal-") as tmp:
            exercise(Path(sys.argv[2]), *sys.argv[3:], None, None, Path(tmp), renewal=True)
    else:
        assert len(sys.argv) == 6
        with tempfile.TemporaryDirectory(prefix="hub-execution-wire-") as tmp:
            exercise(Path(sys.argv[1]), *sys.argv[2:], Path(tmp))
