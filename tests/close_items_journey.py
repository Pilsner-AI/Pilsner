#!/usr/bin/env python3
"""Check mixed close-items results and durable effects on a disposable Linux host."""

import argparse
from datetime import datetime
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire
from service_journey import eventually, stop_owned_worker

REQUEST = "close_items_request"
RESPONSE = "close_items_response"
MISSING_AGENT = "agt_fixture_missing"
MISSING_TERMINAL = "term_fixture_missing"


def batch(unloaded, loaded, terminal):
    return {"agentIds": [MISSING_AGENT, unloaded, loaded, unloaded],
            "terminalIds": [terminal, MISSING_TERMINAL, terminal]}


def check(receipt, request_id, unloaded, loaded, terminal):
    assert set(receipt) == {"agents", "terminals", "requestId"}
    assert receipt["requestId"] == request_id
    agents = receipt["agents"]
    assert [row["agentId"] for row in agents] == [unloaded, loaded, unloaded], agents
    for row in agents:
        assert set(row) == {"agentId", "archivedAt"}
        assert datetime.fromisoformat(row["archivedAt"]).tzinfo is not None
    assert agents[0] == agents[2], "A duplicate agent changed the archive result"
    assert receipt["terminals"] == [
        {"terminalId": terminal, "success": True},
        {"terminalId": MISSING_TERMINAL, "success": False},
        {"terminalId": terminal, "success": True},
    ]
    return {row["agentId"]: row["archivedAt"] for row in agents}


def exercise(binary, root, sdk):
    home, checkout, unrelated = (root / name for name in ("home", "batch", "unrelated"))
    for directory in (home, checkout, unrelated):
        directory.mkdir(mode=0o700)
    fixture = Path(__file__).resolve().parent.parent / "benchmarks/host_soak_provider.py"
    ledger = root / "turns"
    ledger.mkdir()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {"command": sys.executable, "args": ["-B", str(fixture), str(ledger)], "probe": False},
        },
    }))
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.environ.get("PATH", os.defpath),
           "LANG": "C.UTF-8", "SHELL": "/bin/sh", "ENV": os.devnull, "GIT_CONFIG_GLOBAL": os.devnull,
           "GIT_CONFIG_NOSYSTEM": "1"}
    worker = home / "runtime/worker.json"
    marker = unrelated / "unrelated.txt"
    marker.write_text("untouched fixture\n")

    def cli(*args):
        command = subprocess.run([binary, "--home", home, "--json", *args], cwd=checkout,
                                 env=env, capture_output=True, text=True, check=True, timeout=30)
        return json.loads(command.stdout)

    def token():
        return (home / "runtime/local-credential").read_text().strip()

    def create_agent(workspace, title):
        return cli("rpc", "agent.create", json.dumps({
            "workspaceId": workspace, "provider": "codex", "title": title,
        }))["id"]

    def create_terminal(workspace, name):
        return cli("terminal", "create", "--workspace", workspace, "--name", name)

    def terminal_ids(workspace):
        return {row["id"] for row in cli("terminal", "ls", "--workspace", workspace)}

    def archive_times():
        return {row["id"]: row["archivedAt"] for row in cli("agent", "ls", "--all", "--global")}

    labels = ("raw", "0.20.1", "main") if sdk else ("raw",)
    try:
        with FixtureHost(binary, home, env) as daemon:
            daemon.start()
            workspace = cli("workspace", "create", checkout)["id"]
            separate = cli("workspace", "create", unrelated)["id"]
            outside = create_agent(separate, "Unrelated")
            unloaded = {label: create_agent(workspace, f"Unloaded {label}") for label in labels}
            assert archive_times() == {agent: None for agent in [outside, *unloaded.values()]}

            endpoint = daemon.restart()
            # These rows were created in the preceding daemon without a provider launch.
            assert not list(ledger.iterdir()), "An unloaded agent started its provider"
            survivor = create_terminal(separate, "Unrelated shell")
            cases = {}
            for index, label in enumerate(labels):
                loaded = cli("run", "--workspace", workspace, "--provider", "codex", "--no-wait",
                             f"soak {index} 0")["id"]
                assert cli("wait", loaded)["status"] == "idle"
                terminal = create_terminal(workspace, f"Batch shell {label}")
                cases[label] = (unloaded[label], loaded, terminal["id"])
            assert sorted(path.name for path in ledger.iterdir()) == [
                f"{index}.timings" for index in range(len(labels))
            ]
            assert terminal_ids(workspace) == {terminal for _, _, terminal in cases.values()}
            assert terminal_ids(separate) == {survivor["id"]}
            assert all(value is None for value in archive_times().values())

            persisted = {}
            with Wire(endpoint["listen"], token(), str(uuid4())) as wire:
                request_id = str(uuid4())
                wire.send(REQUEST, requestId=request_id, **batch(*cases["raw"]))
                result = wire.receive(RESPONSE, request_id, timeout=15)
                persisted.update(check(result, request_id, *cases["raw"]))
            assert cases["raw"][2] not in terminal_ids(workspace)

            if sdk:
                node = shutil.which("node")
                assert node, "Frozen SDK qualification requires Node"
                data = root / "batches.json"
                receipts = root / "receipts.json"
                data.write_text(json.dumps({
                    label: batch(*cases[label]) for label in ("0.20.1", "main")
                }))
                subprocess.run([node, Path(__file__).with_name("close_items_codec.mjs"), *sdk,
                                endpoint["listen"], data, receipts], check=True, cwd=root, timeout=180,
                               env=env | {"CLOSE_ITEMS_FIXTURE_CREDENTIAL": token()})
                results = json.loads(receipts.read_text())
                assert set(results) == {"0.20.1", "main"}
                for label, result in results.items():
                    persisted.update(check(result, result["requestId"], *cases[label]))

            def verify():
                assert archive_times() == {outside: None, **persisted}
                assert terminal_ids(workspace) == set()
                assert terminal_ids(separate) == {survivor["id"]}
                assert marker.read_text() == "untouched fixture\n"

            verify()
            daemon.restart()
            verify()
            cli("terminal", "kill", survivor["id"], "--workspace", separate)
    finally:
        stop_owned_worker(worker)
        eventually("fixture terminal worker stopped", worker.exists, lambda exists: not exists)
    print("PASS: mixed batch close, inactive storage rows, terminal retirement and unrelated workspace")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="close-items-") as folder:
        exercise(args.binary.resolve(strict=True), Path(folder).resolve(),
                 [path.resolve(strict=True) for path in args.sdk] if args.sdk else None)
