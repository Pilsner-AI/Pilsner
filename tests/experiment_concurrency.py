#!/usr/bin/env python3
"""Exercise a burst of experiment launches and reconnects against a disposable host."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from threading import Barrier
import time
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

COUNT = 20
PREFIX = "workspace.experiment."


def request(wire, operation, receipt=None, **fields):
    rid = receipt or str(uuid4())
    wire.send(PREFIX + operation + ".request", requestId=rid, **fields)
    return wire.receive(PREFIX + operation + ".response", rid, timeout=30)


def exercise(binary, root):
    home, repo = root / "host", root / "checkout"
    home.mkdir(mode=0o700)
    repo.mkdir()
    env = {"HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8", "PATH": os.defpath,
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False} for name in
                      ("claude", "codex", "omp", "opencode", "pi", "copilot")},
    }))
    # Distinct committed values expose any workspace, metric, or receipt mix-up.
    for index in range(COUNT):
        (repo / f"input-{index}").write_bytes(b"x" * (65536 + index))
    for args in [("init", "-q"), ("add", "."), ("-c", "user.name=Fixture", "-c",
                 "user.email=fixture@example.invalid", "commit", "-qm", "inputs")]:
        subprocess.run(["git", *args], cwd=repo, env=env, check=True, timeout=15)
    with FixtureHost(binary, home, env) as host, ThreadPoolExecutor(COUNT) as pool:
        endpoint = host.start()
        server = endpoint["serverId"]
        ws = json.loads(subprocess.check_output(
            [binary, "--home", home, "--json", "workspace", "create", repo],
            cwd=root, env=env, timeout=20))["id"]

        def connect():
            token = (home / "runtime/local-credential").read_text().strip()
            return Wire(endpoint["listen"], token, str(uuid4()))

        definitions = []
        with connect() as owner:
            for index in range(COUNT):
                definition = {
                    "id": "exp_" + str(uuid4()), "workspaceId": ws, "ownerId": "local-owner",
                    "title": f"Burst {index}", "objective": "Measure one committed input", "hypothesis": "",
                    "baselineCommit": "HEAD", "targetHostId": server, "topology": "local",
                    "allowedPaths": [f"input-{index}"], "allowedCommands": ["pilsner:source-bytes"],
                    "providerAllowlist": [], "budget": {"wallClockSeconds": 60, "providerBudgetCents": 0,
                        "computeSeconds": 60, "maxAttempts": 1, "maxArtifactBytes": 65536},
                    "evaluator": {"command": "pilsner:source-bytes", "metricName": "bytes",
                        "direction": "lowerIsBetter", "targetValue": None, "tolerance": None,
                        "version": "v1", "protectedPaths": []},
                    "createdAt": "2026-12-29T00:00:00Z", "updatedAt": "2026-12-29T00:00:00Z",
                }
                stored = request(owner, "create", definition=definition)["experiment"]
                definitions.append((stored["id"], str(uuid4())))

        def launch(index, client, barrier):
            experiment, receipt = definitions[index]
            barrier.wait(25)
            start = time.monotonic()
            reply = request(client, "control", receipt, experimentId=experiment,
                            targetHostId=server, action="launch")
            assert reply["accepted"] and reply["run"]["id"] == "exprun_" + receipt
            return time.monotonic() - start

        def burst(stage):
            gate = Barrier(COUNT)
            with ExitStack() as clients:
                sockets = [clients.enter_context(connect()) for _ in range(COUNT)]
                latencies = sorted(pool.map(lambda i: launch(i, sockets[i], gate), range(COUNT)))
            print(f"{stage}: {COUNT} replies, median {latencies[COUNT//2]*1000:.0f} ms, "
                  f"max {max(latencies)*1000:.0f} ms", flush=True)

        def check(index):
            experiment, receipt = definitions[index]
            deadline = time.monotonic() + 45
            with connect() as client:
                while True:
                    snapshot = request(client, "inspect", experimentId=experiment)
                    assert len(snapshot["runs"]) == len(snapshot["attempts"]) == 1
                    run = snapshot["runs"][0]
                    assert run["id"] == "exprun_" + receipt and run["attemptCount"] == 1
                    if snapshot["metrics"]:
                        assert run["status"] == "paused"
                        assert [m["value"] for m in snapshot["metrics"]] == [str(65536 + index)]
                        return
                    assert run["status"] != "crashed" and time.monotonic() < deadline, run["status"]
                    time.sleep(0.1)

        burst("launch")
        burst("reconnect and replay")
        list(pool.map(check, range(COUNT)))
        endpoint = host.restart()
        assert endpoint["serverId"] == server
        burst("restart and replay")
        list(pool.map(check, range(COUNT)))
        print("PASS: 20 distinct experiments, one run, attempt and exact metric each after all replays")


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 2:
        sys.exit("Use python3 -B tests/experiment_concurrency.py PILSNER")
    with tempfile.TemporaryDirectory(prefix="experiment-concurrency-") as tmp:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(tmp))
