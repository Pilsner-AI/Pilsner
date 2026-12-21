#!/usr/bin/env python3
"""Exercise provider-native job rosters on an isolated daemon and owner socket."""
import argparse
from datetime import datetime
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from background_work_journey import LIST, STOP, STOP_ERROR, UPDATE, call, exchange, subscribe
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire
from provider_jobs_peer import DROP, LIVE, NATIVE, PRIVATE, QUIET, shell

PRIVATE_MARKERS = (PRIVATE, NATIVE, "Child fixture", "Workflow fixture")


def safe(value, extra=()):
    text = json.dumps(value)
    assert not any(marker in text for marker in (*PRIVATE_MARKERS, *extra)), (
        "Provider job command, native ID, subagent or workflow leaked"
    )


def active(items, stage):
    safe(items)
    assert {row["description"] for row in items} == (
        {shell(stage), "Monitor fixture"} if stage != 4 else {shell(stage)}
    ), items
    assert len(items) == (1 if stage == 4 else 2), items
    by_kind = {item["kind"]: item for item in items}
    assert set(by_kind) == ({"shell"} if stage == 4 else {"shell", "monitor"}), items
    assert by_kind["shell"]["description"] == shell(stage), items
    for item in items:
        assert item["id"] and datetime.fromisoformat(item["startedAt"]).tzinfo, item
        assert "stopToken" not in item and item.get("canStop") is not True, item
        assert "command" not in item, item
    assert len({item["id"] for item in items}) == len(items), items
    return {kind: item["id"] for kind, item in by_kind.items()}


def stage_file(root, adapter, stage):
    path = root / (adapter + ".stage")
    draft = path.with_suffix(".new")
    draft.write_text(str(stage))
    draft.replace(path)


def exercise(binary, root, sdk):
    home, checkout = root / "home", root / "checkout"
    home.mkdir()
    checkout.mkdir()
    providers = {name: {"disabled": True, "probe": False}
                 for name in ("codex", "copilot", "opencode", "pi")}
    for adapter in ("claude", "omp"):
        providers[adapter] = {
            "command": sys.executable,
            "args": ["-B", str(Path(__file__).with_name("provider_jobs_peer.py").resolve()), str(root), adapter],
            "probe": False, "timeoutSeconds": 180,
        }
    (home / "config.json").write_text(json.dumps({"listen": "127.0.0.1:0", "providers": providers}))
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.environ.get("PATH", os.defpath),
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "LANG": "C.UTF-8"}

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args], cwd=checkout,
                                env=env, capture_output=True, check=True, timeout=40)
        return json.loads(result.stdout)

    def credential():
        return (home / "runtime/local-credential").read_text().strip()

    def connect(endpoint):
        socket = Wire(endpoint["listen"], credential(), str(uuid4()), owned=True)
        assert socket.server_info["features"].get("agentBackgroundWork") is True
        return socket

    def inventory(wire, agent):
        data = call(wire, LIST, agentId=agent)
        assert data["agentId"] == agent and data["error"] is None, data
        safe(data)
        return data["items"]

    agents = set()

    def next_notice(wire, subscription, timeout=15):
        body = wire.receive(UPDATE, timeout=timeout)
        assert body.get("subscriptionId") == subscription, body
        assert body["agentId"] in agents, body
        safe(body)
        return body

    def notice(wire, subscription, agent, predicate):
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            body = next_notice(wire, subscription, max(0.1, deadline - time.monotonic()))
            if body["agentId"] == agent and predicate(body["items"]):
                return body["items"]
        raise AssertionError(f"Missing inventory change for {agent}")

    def timeline(wire, agent, extra=()):
        for projection in ("canonical", "projected"):
            page = exchange(wire, "fetch_agent_timeline_request", "fetch_agent_timeline_response",
                            agentId=agent, direction="tail", projection=projection, limit=50)
            assert page["error"] is None and page["entries"], page
            safe(page, extra)
        safe(cli("logs", agent), extra)

    def wait(agent):
        assert cli("wait", agent)["status"] == "idle"

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        workspace = cli("workspace", "create", checkout)["id"]
        with connect(endpoint) as reader, connect(endpoint) as events:
            subscription = subscribe(events)
            claude = cli("run", "--workspace", workspace, "--provider", "claude", "--no-wait", LIVE)["id"]
            agents.add(claude)
            first = notice(events, subscription, claude, lambda rows: len(rows) == 2)
            claude_ids = active(first, 0)
            assert inventory(reader, claude) == first

            omp = cli("run", "--workspace", workspace, "--provider", "omp", "--no-wait", LIVE)["id"]
            agents.add(omp)
            second = notice(events, subscription, omp, lambda rows: len(rows) == 2)
            omp_ids = active(second, 0)
            assert set(claude_ids.values()).isdisjoint(omp_ids.values())
            assert inventory(reader, claude) == first
            assert inventory(reader, omp) == second

            denied = call(reader, STOP, agentId=claude, itemId=claude_ids["shell"], stopToken="fixture")
            assert denied["error"] == STOP_ERROR, denied
            assert inventory(reader, claude) == first
            assert inventory(reader, omp) == second

            if sdk:
                node = shutil.which("node")
                assert node, "Frozen SDK qualification requires Node"
                subprocess.run([node, Path(__file__).with_name("provider_jobs_codec.mjs"), *sdk,
                                endpoint["listen"], root, claude, omp],
                               env=env | {"PROVIDER_JOBS_CREDENTIAL": credential()}, check=True, timeout=120)
            else:
                for adapter in ("claude", "omp"):
                    stage_file(root, adapter, 2)
            # A foreign Claude empty roster and an exact repeat of each valid roster
            # must not add events, transiently clear rows, or replace their IDs.
            expected_ids = {claude: claude_ids, omp: omp_ids}
            for stage in ((1, 2) if sdk else (2,)):
                seen = set()
                for _ in expected_ids:
                    event = next_notice(events, subscription)
                    agent = event["agentId"]
                    assert agent not in seen, "Unexpected repeat or foreign provider roster"
                    seen.add(agent)
                    assert active(event["items"], stage) == expected_ids[agent]
            exchange(events, "ping", "pong", reject=(UPDATE,))
            for agent, ids in expected_ids.items():
                assert active(inventory(reader, agent), 2) == ids

            stage_file(root, "claude", 3)
            notice(events, subscription, claude, lambda rows: not rows)
            assert inventory(reader, claude) == []
            assert active(inventory(reader, omp), 2) == omp_ids

            stage_file(root, "claude", 4)
            replacement = active(notice(events, subscription, claude, lambda rows: len(rows) == 1), 4)
            assert replacement["shell"] not in claude_ids.values()
            stage_file(root, "claude", 5)
            wait(claude)
            notice(events, subscription, claude, lambda rows: not rows)
            assert inventory(reader, claude) == []
            assert active(inventory(reader, omp), 2) == omp_ids

            result = exchange(reader, "cancel_agent_request", "cancel_agent_response", agentId=omp)
            assert result["error"] is None, result
            wait(omp)
            notice(events, subscription, omp, lambda rows: not rows)
            assert inventory(reader, omp) == []

            for agent in (claude, omp):
                cli("agent", "send", agent, "--no-wait", QUIET)
                wait(agent)
                assert inventory(reader, agent) == []
                timeline(reader, agent)
            exchange(events, "ping", "pong", reject=(UPDATE,))

            # Start another held turn on each established agent, then lose only Claude.
            for adapter in ("claude", "omp"):
                (root / (adapter + ".stage")).unlink()
            held = {}
            for agent in (claude, omp):
                cli("agent", "send", agent, "--no-wait", LIVE)
                held[agent] = notice(events, subscription, agent, lambda rows: len(rows) == 2)
                active(held[agent], 0)
                assert inventory(reader, agent) == held[agent]

            stage_file(root, "claude", DROP)
            cleared = next_notice(events, subscription)
            assert cleared["agentId"] == claude and cleared["items"] == [], cleared
            assert inventory(reader, claude) == []
            assert inventory(reader, omp) == held[omp]
            exchange(events, "ping", "pong", reject=(UPDATE,))

            # The unrelated roster can still update while its original turn is held.
            stage_file(root, "omp", 1)
            survivor = next_notice(events, subscription)
            assert survivor["agentId"] == omp, survivor
            assert active(survivor["items"], 1) == active(held[omp], 0)
            assert inventory(reader, omp) == survivor["items"]
            assert inventory(reader, claude) == []
            result = exchange(reader, "cancel_agent_request", "cancel_agent_response", agentId=omp)
            assert result["error"] is None, result
            wait(omp)
            notice(events, subscription, omp, lambda rows: not rows)
            exchange(events, "ping", "pong", reject=(UPDATE,))
            ephemeral = ("Monitor fixture", *(shell(i) for i in (0, 1, 2, 4)),
                         *(item["id"] for rows in held.values() for item in rows))
            for agent in (claude, omp):
                timeline(reader, agent, ephemeral)
            database = home / "data/pilsner.db"
            assert database.is_file()
            for path in sorted(database.parent.glob(database.name + "*")):
                data = path.read_bytes()
                assert not any(marker.encode() in data for marker in (*PRIVATE_MARKERS, *ephemeral)), (
                    f"Provider job data was written to {path.name}"
                )

        restarted = daemon.restart()
        with connect(restarted) as reader:
            for agent in (claude, omp):
                assert inventory(reader, agent) == []
                timeline(reader, agent, ephemeral)
    print("PASS: Claude and OMP jobs, scoped updates, redaction, completion, cancellation, process loss and restart")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="provider-jobs-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(),
                 [path.resolve(strict=True) for path in args.sdk] if args.sdk else None)
