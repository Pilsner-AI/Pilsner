#!/usr/bin/env python3
"""Exercise durable creation and owned observations over a private loopback host."""
import argparse
from contextlib import ExitStack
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
from service_journey import eventually

SUBSCRIBE = "creation.subscribe"
RELEASE = "subscription.release"
UPDATES = ("workspace.create.update", "agent.create.update")
PHASE = {name: index for index, name in enumerate(
    ("accepted", "workspace_ready", "agent_ready", "prompt_started", "completed")
)}


class CreationWire(Wire):
    capture_outbound = set(UPDATES)


def call(peer, request, response, *, rejected_updates=(), **fields):
    correlation = str(uuid4())
    peer.send(request, requestId=correlation, **fields)
    return peer.receive(response, correlation, timeout=20, reject_unexpected=rejected_updates)


def subscribe(peer, kind, key, updates=True):
    result = call(peer, SUBSCRIBE + ".request", SUBSCRIBE + ".response",
                  kind=kind, idempotencyKey=key, subscribe=updates)
    assert result["error"] is None, result
    assert bool(result.get("subscriptionId")) is updates, result
    return result


def release(peer, subscription):
    result = call(peer, RELEASE + ".request", RELEASE + ".response", subscriptionId=subscription)
    assert result["subscriptionId"] == subscription, result


def ping(peer, silent=False):
    call(peer, "ping", "pong", rejected_updates=UPDATES if silent else ())


def create(peer, kind, fields, *, rejected=False):
    route = kind + ".create"
    result = call(peer, route + ".request", route + ".response", subscribe=False, **fields)
    if rejected:
        assert isinstance(result["error"], str) and result["error"], result
        assert result.get(kind) is None, result
        return result
    assert result["error"] is None and result[kind]["id"], result
    return result


def observed(peer, capture, subscription, kind, key):
    while not any(frame["message"]["payload"]["phase"] in ("completed", "failed")
                  for _, frame in capture):
        peer.receive(kind + ".create.update", timeout=20)
    ping(peer)
    snapshots = []
    for _, frame in capture:
        message = frame["message"]
        assert message["type"] == kind + ".create.update"
        payload = message["payload"].copy()
        assert payload.pop("subscriptionId") == subscription, payload
        assert payload["kind"] == kind and payload["idempotencyKey"] == key, payload
        assert payload["phase"] in PHASE and payload["error"] is None, payload
        snapshots.append(payload)
    assert len(snapshots) >= 2, snapshots
    assert snapshots[-1]["phase"] == "completed", snapshots
    assert all(previous["revision"] < current["revision"] and
               PHASE[previous["phase"]] < PHASE[current["phase"]]
               for previous, current in zip(snapshots, snapshots[1:])), snapshots
    return snapshots[-1]


def exercise(binary, root, sdk):
    home, checkout = root / "home", root / "checkout"
    home.mkdir()
    checkout.mkdir()
    log = root / "provider.jsonl"
    provider = Path(__file__).resolve().parents[1] / "crates/providers/tests/provider_fixture.py"
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {"command": sys.executable, "args": ["-B", str(provider), "codex"],
                      "env": {"CODEX_CONTROLS_LOG": str(log)}, "probe": False},
        },
    }))
    env = {"HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args], env=env, cwd=checkout,
                                capture_output=True, text=True, timeout=30, check=True)
        return json.loads(result.stdout)

    workspace = "wks_" + uuid4().hex[:16]
    agent = str(uuid4())
    workspace_request = {"idempotencyKey": "creation-workspace-fixture", "workspaceId": workspace,
                         "title": "Receipt workspace", "source": {"kind": "directory", "path": str(checkout)}}
    prompt = "Count this initial creation prompt once"
    agent_request = {
        "idempotencyKey": "creation-agent-fixture", "workspaceId": workspace, "agentId": agent,
        "config": {"provider": "codex", "cwd": str(checkout), "title": "Receipt agent"},
        "clientMessageId": str(uuid4()), "initialPrompt": prompt,
    }

    def initial_turns():
        if not log.exists():
            return []
        requests = [json.loads(line) for line in log.read_text().splitlines()]
        return [entry["params"]["input"][0]["text"] for entry in requests if entry["method"] == "turn/start"]

    def resources():
        assert [row["id"] for row in cli("workspace", "list")] == [workspace]
        assert [row["id"] for row in cli("agent", "list")] == [agent]

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()

        def credential():
            return (home / "runtime/local-credential").read_text().strip()

        def wire(label, capture=None):
            result = CreationWire(endpoint["listen"], credential(), label, capture=capture)
            assert result.server_info["features"]["creationLifecycle"] is True
            return result

        done = {}
        for kind, fields in (("workspace", workspace_request), ("agent", agent_request)):
            key = fields["idempotencyKey"]
            capture = []
            with ExitStack() as stack:
                creator = stack.enter_context(wire(kind + "-creator"))
                watcher = stack.enter_context(wire(kind + "-watcher", capture))
                released = stack.enter_context(wire(kind + "-released"))
                idle = stack.enter_context(wire(kind + "-idle"))
                assert subscribe(idle, kind, key, updates=False)["snapshot"] is None
                selected = subscribe(watcher, kind, key)
                cancelled = subscribe(released, kind, key)
                assert selected["snapshot"] is None and cancelled["snapshot"] is None
                assert selected["subscriptionId"] != cancelled["subscriptionId"]
                release(released, cancelled["subscriptionId"])
                result = create(creator, kind, fields)
                newest = observed(watcher, capture, selected["subscriptionId"], kind, key)
                assert result[kind]["id"] == fields[kind + "Id"], result
                assert newest[kind + "Id"] == result[kind]["id"] and newest["workspaceId"] == workspace
                assert result["creation"] == newest, result
                ping(idle, silent=True)
                ping(released, silent=True)
                release(watcher, selected["subscriptionId"])
                done[kind] = newest
            with wire(kind + "-reconnected") as replay:
                snapshot = subscribe(replay, kind, key, updates=False)["snapshot"]
                assert snapshot == done[kind], snapshot
                assert create(replay, kind, fields)["creation"] == newest
                changes = {"title": "Conflicting name"} if kind == "workspace" else {"initialPrompt": "Duplicate"}
                create(replay, kind, fields | changes, rejected=True)
                ping(replay, silent=True)

        eventually("exact initial prompt dispatch", initial_turns, lambda turns: turns == [prompt])
        resources()
        endpoint = host.restart()
        with wire("restarted") as peer:
            for kind, fields in (("workspace", workspace_request), ("agent", agent_request)):
                assert subscribe(peer, kind, fields["idempotencyKey"], updates=False)["snapshot"] == done[kind]
                assert create(peer, kind, fields)["creation"] == done[kind]
            assert subscribe(peer, "agent", "never-created", updates=False)["snapshot"] is None
            ping(peer, silent=True)
        resources()
        assert initial_turns() == [prompt]

        if sdk:
            node = shutil.which("node")
            assert node
            subprocess.run([node, Path(__file__).with_name("creation_codec.mjs"), *sdk,
                            endpoint["listen"], checkout], check=True, timeout=180,
                           env=env | {"CREATION_FIXTURE_CREDENTIAL": credential()})
            assert len(cli("workspace", "list")) == 3 and len(cli("agent", "list")) == 3
            assert initial_turns() == [prompt]

        # The profile is disabled. Registration and the initial queue transaction
        # can commit, but the owning client must never see a started prompt.
        unavailable = {
            "workspaceId": workspace,
            "agentId": str(uuid4()),
            "config": {"provider": "claude", "title": "Saved after launch refusal", "cwd": str(checkout)},
            "idempotencyKey": "disabled-launch",
            "initialPrompt": "A disabled provider must not run",
        }
        captured = []
        with wire("disabled", captured) as peer:
            failed = call(peer, "agent.create.request", "agent.create.response",
                          subscribe=True, **unavailable)
            assert failed["error"] and failed["agent"]["id"] == unavailable["agentId"], failed
            receipt = failed["creation"]
            assert receipt["phase"] == "failed" and receipt["failedStage"] == "prompt", receipt
            assert [frame["message"]["payload"]["phase"] for _, frame in captured] == [
                "accepted", "agent_ready", "failed",
            ]
        endpoint = host.restart()
        with wire("after-refusal") as peer:
            replay = call(peer, "agent.create.request", "agent.create.response", **unavailable)
            assert replay["creation"] == receipt
            assert subscribe(peer, "agent", "disabled-launch", updates=False)["snapshot"] == receipt
        assert sum(row["id"] == unavailable["agentId"] for row in cli("agent", "list")) == 1
        assert initial_turns() == [prompt]
        print("PASS: disabled provider preserved the registered agent without claiming prompt startup")
    print("PASS: creation observations, replay, restart, exact IDs and a single initial prompt")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-creation-contract-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
