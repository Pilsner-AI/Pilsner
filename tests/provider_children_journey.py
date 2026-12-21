#!/usr/bin/env python3
"""Exercise native Codex child observations on a disposable loopback host."""
import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from time import monotonic
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

LIST = "agent.provider_subagents.list"
HISTORY = "agent.provider_subagents.timeline.get"
UPDATE = "agent.provider_subagents.update"
EVENTS = "session.events.set_subscription"
RELEASE = "subscription.release"


class ChildWire(Wire):
    def _send_json(self, frame):
        if frame["type"] == "hello":
            frame["capabilities"] = {"owned_subscriptions": True, "provider_subagents": True,
                                     "projected_subagent_timeline": True}
        super()._send_json(frame)


def call(wire, method, **fields):
    return exchange(wire, method + ".request", method + ".response", **fields)


def exchange(wire, request, response, *, reject=(), **fields):
    correlation = str(uuid4())
    wire.send(request, requestId=correlation, **fields)
    return wire.receive(response, correlation, timeout=15, reject_unexpected=reject)


def ping(wire, *, reject=()):
    return exchange(wire, "ping", "pong", reject=reject)


def child_update(wire, subscription, parent, marker=None, timeout=10):
    deadline = monotonic() + timeout
    while True:
        body = wire.receive(UPDATE, timeout=deadline - monotonic())
        assert body["subscriptionId"] == subscription, body
        actual_parent = body["subagent"]["parentAgentId"] if body["kind"] == "upsert" else body["parentAgentId"]
        assert actual_parent == parent, body
        if marker is None or marker in json.dumps(body):
            return body


def exercise(binary, root, sdk):
    home, checkout = root / "home", root / "checkout"
    home.mkdir()
    checkout.mkdir()
    fixture = Path(__file__).resolve().with_name("provider_children_fixture.py")
    config = {
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {"command": shutil.which("python3"), "args": ["-B", str(fixture)], "probe": False},
        },
    }
    (home / "config.json").write_text(json.dumps(config))
    env = {"HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args], cwd=checkout,
                                env=env, capture_output=True, text=True, check=True, timeout=30)
        return json.loads(result.stdout)

    def actor(label, endpoint):
        return ChildWire(endpoint["listen"], credential(), label)

    def credential():
        return (home / "runtime/local-credential").read_text().strip()

    def action(agent, prompt):
        cli("agent", "send", agent, "--no-wait", prompt)
        result = cli("wait", agent)
        assert result["status"] == "idle" and result["lastMessage"] == "Parent-only", result

    def children(wire, parent):
        result = call(wire, LIST, parentAgentId=parent)
        assert result["parentAgentId"] == parent and result["error"] is None, result
        assert all(row["parentAgentId"] == parent and row["provider"] == "codex"
                   for row in result["subagents"]), result
        return result["subagents"]

    def history(wire, parent, child, **fields):
        reply = call(wire, HISTORY, parentAgentId=parent, subagentId=child, **fields)
        assert reply["parentAgentId"] == parent and reply["subagentId"] == child, reply
        return reply

    def texts(rows):
        return [row["item"].get("text") for row in rows if row["item"].get("text") is not None]

    def owner(wire):
        return call(wire, EVENTS, events=[UPDATE])["subscriptionId"]

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        workspace = cli("workspace", "create", checkout)["id"]
        parent, foreign = (cli("rpc", "agent.create", json.dumps({
            "workspaceId": workspace, "title": title, "provider": "codex",
        }))["id"] for title in ("Parent", "Other parent"))
        with ExitStack() as stack:
            first = stack.enter_context(actor("child-owner-first", endpoint))
            second = stack.enter_context(actor("child-owner-second", endpoint))
            observer = stack.enter_context(actor("child-observer", endpoint))
            assert children(observer, parent) == []
            first_id = owner(first)
            second_id = owner(second)
            assert first_id != second_id
            action(parent, "Discover children")
            for wire, subscription in [(first, first_id), (second, second_id)]:
                child_update(wire, subscription, parent, "Child-gamma")
            # Receipt completion and observed delivery precede this control round trip.
            ping(observer, reject=(UPDATE,))
            catalog = children(observer, parent)
            assert len(catalog) == 2 and all(row["status"] == "completed" for row in catalog), catalog
            assert catalog[0]["id"] != catalog[1]["id"]
            assert [row["title"] for row in catalog] == ["Codex subagent 1", "Codex subagent 2"]
            child, other = (row["id"] for row in catalog)
            assert texts(history(observer, parent, other)["rows"]) == ["Other-child-only"]

            tail = history(observer, parent, child, direction="tail", limit=1)
            assert tail["error"] is None and tail["projection"] == "projected", tail
            assert tail["hasOlder"] and not tail["hasNewer"] and len(tail["rows"]) == 1, tail
            older = history(observer, parent, child, direction="before", limit=2, cursor=tail["startCursor"])
            assert older["error"] is None and older["hasNewer"] and older["rows"], older
            catchup = history(observer, parent, child, direction="after", limit=64, cursor=older["endCursor"])
            assert catchup["rows"] == tail["rows"], (catchup, tail)
            full = history(observer, parent, child)
            assert full["error"] is None and texts(full["rows"]) == ["Child-alpha", "Child-beta", "Child-gamma"], full
            assert tail["epoch"] == older["epoch"] == full["epoch"]
            stale = history(observer, parent, child, direction="after", limit=1,
                            cursor={"epoch": "old-fixture-epoch", "seq": 1})
            assert stale["staleCursor"] and stale["reset"], stale
            assert stale["rows"] == tail["rows"], stale
            with Wire(endpoint["listen"], credential(), "child-unprojected") as unsupported:
                view = history(unsupported, parent, child)
                assert view["error"] and view["rows"] == [], view

            # Release one owner while the second still proves live dispatch.
            assert call(first, RELEASE, subscriptionId=first_id)["subscriptionId"] == first_id
            # Drain already delivered pre-release updates before triggering new work.
            ping(first)
            action(parent, "Child after release")
            child_update(second, second_id, parent, "Child-after-release")
            ping(first, reject=(UPDATE,))
            ping(observer, reject=(UPDATE,))
            assert call(second, RELEASE, subscriptionId=second_id)["subscriptionId"] == second_id
            action(foreign, "Isolated parent")
            foreign_list = children(observer, foreign)
            assert len(foreign_list) == 1 and foreign_list[0]["id"] != child, foreign_list
            assert texts(history(observer, foreign, foreign_list[0]["id"])["rows"]) == ["Foreign-child-only"]
            for attempted in (history(observer, foreign, child),
                              history(observer, parent, foreign_list[0]["id"]),
                              history(observer, parent, "unknown-child")):
                assert attempted["error"] and attempted["rows"] == [], attempted
            parent_timeline = exchange(observer, "fetch_agent_timeline_request", "fetch_agent_timeline_response",
                                       agentId=parent, direction="tail", limit=64)
            serialized = json.dumps(parent_timeline)
            assert "Parent-only" in serialized and "Child-alpha" not in serialized \
                and "Child-after-release" not in serialized, parent_timeline
            final = history(observer, parent, child)
            assert texts(final["rows"])[-1] == "Child-after-release", final

        endpoint = host.restart()
        with actor("child-after-restart", endpoint) as restarted:
            after = history(restarted, parent, child)
            assert after["epoch"] == final["epoch"] and after["rows"] == final["rows"], after
            reopened = children(restarted, parent)
            assert [row["id"] for row in reopened] == [child, other]
            assert [row["title"] for row in reopened] == [row["title"] for row in catalog]
            assert history(restarted, foreign, child)["error"]
            ping(restarted, reject=(UPDATE,))
        if sdk:
            node = shutil.which("node")
            assert node, "Pinned SDK verification requires Node"
            subprocess.run([node, Path(__file__).with_name("provider_children_codec.mjs"),
                            *sdk, endpoint["listen"], parent, foreign, child], check=True, timeout=180,
                           env={**env, "CHILD_FIXTURE_CREDENTIAL": credential()})
    print("PASS: native child list, history, subscription ownership, refusal, and restart")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_0_21_3"))
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-provider-children-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
