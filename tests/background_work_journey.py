#!/usr/bin/env python3
"""Exercise owned heartbeat inventory over the real, disposable daemon."""
import argparse
from contextlib import ExitStack
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


LIST = "agent.background_work.list"
STOP = "agent.background_work.stop"
UPDATE = "agent.background_work.update"
SUBSCRIBE = "session.events.set_subscription"
RELEASE = "subscription.release"
STOP_ERROR = "Background work is no longer available to stop"
NAME = "Fixture heartbeat"
PRIVATE_PROMPT = "private background work fixture prompt"


def exchange(wire, request, response, *, request_id=None, reject=(), **fields):
    request_id = request_id or str(uuid4())
    wire.send(request, requestId=request_id, **fields)
    reply = wire.receive(response, request_id, timeout=15, reject_unexpected=reject)
    assert reply["requestId"] == request_id
    return reply


def call(wire, method, **fields):
    return exchange(wire, method + ".request", method + ".response", **fields)


def barrier(wire, *, silent=False):
    exchange(wire, "ping", "pong", reject=(UPDATE,) if silent else ())


def subscribe(wire):
    result = call(wire, SUBSCRIBE, events=[UPDATE])
    assert result["subscriptionId"], result
    return result["subscriptionId"]


def release(wire, subscription):
    result = call(wire, RELEASE, subscriptionId=subscription)
    assert result["subscriptionId"] == subscription, result


def rows(items, expected):
    assert [item["id"] for item in items] == expected, items
    assert PRIVATE_PROMPT not in json.dumps(items), items
    for item in items:
        assert item["kind"] == "heartbeat" and item["description"] == NAME, item
        assert item["canStop"] is True and isinstance(item["stopToken"], str) and item["stopToken"], item
        assert "command" not in item and "prompt" not in item, item
        assert datetime.fromisoformat(item["startedAt"]).tzinfo, item
    return items


def inventory(wire, agent, expected):
    body = call(wire, LIST, agentId=agent)
    assert body["agentId"] == agent and body["error"] is None, body
    return rows(body["items"], expected)


def update(wire, subscription, agent, expected):
    body = wire.receive(UPDATE, timeout=15)
    assert body["subscriptionId"] == subscription and body["agentId"] == agent, body
    return rows(body["items"], expected)


def stop(wire, agent, item, *, token=None, error=None, request_id=None, replay=False):
    reply = call(wire, STOP, request_id=request_id, agentId=agent, itemId=item["id"],
                 stopToken=item["stopToken"] if token is None else token)
    assert reply["agentId"] == agent and reply["itemId"] == item["id"], reply
    assert reply["error"] in ((error, None) if replay else (error,)), reply


def exercise(binary, root, sdk):
    home, checkout = root / "home", root / "checkout"
    home.mkdir()
    checkout.mkdir()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            name: {"disabled": True, "probe": False}
            for name in ("codex", "claude", "copilot", "omp", "opencode", "pi")
        },
    }))
    env = {
        "HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
        "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
    }

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args], cwd=checkout,
                                env=env, capture_output=True, text=True, check=True, timeout=30)
        return json.loads(result.stdout)

    def credential():
        return (home / "runtime/local-credential").read_text().strip()

    def connect(endpoint, label):
        wire = Wire(endpoint["listen"], credential(), label, owned=True)
        features = wire.server_info["features"]
        if features.get("agentBackgroundWork") is not True or features.get("agentBackgroundWorkStop") is not True:
            wire.close()
            raise AssertionError("Daemon does not advertise inventory and stop support")
        return wire

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        workspace = cli("workspace", "create", checkout)["id"]
        first, second = (cli("rpc", "agent.create", json.dumps({
            "workspaceId": workspace, "provider": "codex", "title": title,
        }))["id"] for title in ("Heartbeat owner", "Heartbeat neighbor"))
        run_date = datetime.now(timezone.utc) + timedelta(days=30)

        def heartbeat(agent):
            schedule = cli("rpc", "schedule.tools.create-heartbeat", json.dumps({
                "workspaceId": workspace, "callerAgentId": agent, "name": NAME,
                "prompt": PRIVATE_PROMPT,
                "cron": f"{run_date.minute} {run_date.hour} {run_date.day} {run_date.month} *",
                "timezone": "UTC",
            }))
            assert schedule["status"] == "active" and schedule["nextRunAt"], schedule
            assert schedule["id"].startswith("sch_"), schedule
            return "heartbeat:" + schedule["id"]

        with ExitStack() as stack:
            a = stack.enter_context(connect(endpoint, "background-owner-a"))
            b = stack.enter_context(connect(endpoint, "background-owner-b"))
            idle = stack.enter_context(connect(endpoint, "background-no-owner"))
            inventory(idle, first, [])
            a_id, b_id = subscribe(a), subscribe(b)
            assert a_id != b_id

            first_id = heartbeat(first)
            first_row, = inventory(idle, first, [first_id])
            assert update(a, a_id, first, [first_id]) == [first_row]
            assert update(b, b_id, first, [first_id]) == [first_row]
            brief = exchange(idle, "schedule/list", "schedule/list/response", pilsnerHeartbeatSummaries=True)
            assert not brief["error"] and PRIVATE_PROMPT not in json.dumps(brief)
            summary, = brief["schedules"]
            assert summary["id"] == first_id.removeprefix("heartbeat:")
            assert summary["name"] == NAME and summary["nextRunAt"] and not summary["prompt"].strip()
            full = exchange(idle, "schedule/list", "schedule/list/response")
            assert full["schedules"][0]["prompt"] == PRIVATE_PROMPT
            snapshot = exchange(idle, "fetch_agent_request", "fetch_agent_response", agentId=first)
            assert snapshot["agent"]["backgroundWork"] == {"count": 1, "heartbeatCount": 1, "runningCount": 0}

            neighbor_id = heartbeat(second)
            neighbor, = inventory(idle, second, [neighbor_id])
            assert neighbor_id != first_id
            assert update(a, a_id, second, [neighbor_id]) == [neighbor]
            assert update(b, b_id, second, [neighbor_id]) == [neighbor]
            barrier(idle, silent=True)

            stop(idle, first, first_row, token="invalid-fixture", error=STOP_ERROR)
            stop(idle, second, first_row, error=STOP_ERROR)
            stop(idle, second, neighbor, token=first_row["stopToken"], error=STOP_ERROR)
            assert inventory(idle, first, [first_id]) == [first_row]
            assert inventory(idle, second, [neighbor_id]) == [neighbor]
            barrier(a, silent=True)
            barrier(b, silent=True)

            original_stop = str(uuid4())
            stop(idle, first, first_row, request_id=original_stop)
            update(a, a_id, first, [])
            update(b, b_id, first, [])
            stop(idle, first, first_row, error=STOP_ERROR)
            release(a, a_id)
            barrier(a, silent=True)

            replacement_id = heartbeat(first)
            replacement, = inventory(idle, first, [replacement_id])
            assert replacement_id != first_id
            assert replacement["stopToken"] != first_row["stopToken"]
            assert update(b, b_id, first, [replacement_id]) == [replacement]
            barrier(a, silent=True)
            barrier(idle, silent=True)

            # A replay may return the original receipt, but it cannot touch the replacement.
            stop(idle, first, first_row, error=STOP_ERROR, request_id=original_stop, replay=True)
            stop(idle, first, first_row, error=STOP_ERROR)
            stop(idle, first, replacement, token=first_row["stopToken"], error=STOP_ERROR)
            assert inventory(idle, first, [replacement_id]) == [replacement]
            assert inventory(idle, second, [neighbor_id]) == [neighbor]
            release(b, b_id)

        restarted = host.restart()
        assert restarted["serverId"] == endpoint["serverId"] and restarted["pid"] != endpoint["pid"]
        with connect(restarted, "background-restart") as current:
            replacement, = inventory(current, first, [replacement_id])
            inventory(current, second, [neighbor_id])
            stop(current, first, first_row, error=STOP_ERROR)
            stop(current, first, replacement, token=first_row["stopToken"], error=STOP_ERROR)
            barrier(current, silent=True)
            owned = subscribe(current)
            # Stop commits before its reply. The subscription can publish first;
            # Wire.receive normally consumes unrelated frames during correlation.
            observed = []
            current.capture_outbound = {UPDATE, STOP + ".response"}
            current.capture = observed
            stop(current, first, replacement)
            if len(observed) == 1:
                update(current, owned, first, [])
            barrier(current, silent=True)
            messages = [frame["message"] for direction, frame in observed if direction == "outbound"]
            assert sorted(message["type"] for message in messages) == [STOP + ".response", UPDATE]
            notice, = [message["payload"] for message in messages if message["type"] == UPDATE]
            assert notice["agentId"] == first and notice["subscriptionId"] == owned
            rows(notice["items"], [])
            print("PASS: same-socket stop order:", ", ".join(message["type"] for message in messages))
            current.capture = None
            inventory(current, first, [])
            inventory(current, second, [neighbor_id])
            release(current, owned)
            sdk_first_id = heartbeat(first) if sdk else None
            barrier(current, silent=True)

        if sdk:
            node = shutil.which("node")
            assert node, "Pinned SDK verification requires Node"
            subprocess.run([
                node, Path(__file__).with_name("background_work_codec.mjs"), *sdk,
                restarted["listen"], first, sdk_first_id, second, neighbor_id,
            ], check=True, timeout=180,
                env={**env, "BACKGROUND_FIXTURE_CREDENTIAL": credential()})
    print("PASS: safe heartbeat inventory, owned updates and release, scoped stop and replay, restart")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_0_21_3"))
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-background-work-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
