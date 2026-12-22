#!/usr/bin/env python3
"""Verify Codex warnings in modern and legacy owned timeline views."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

FIRST = "Fixture warning one"
SECOND = "Fixture warning two\x07"
FOREIGN = "Unrelated fixture warning"
PRIVATE = "fixture-private-warning-detail"
THREAD = "fixture-native-warning-thread"
PROMPT = "Run the synthetic warning turn"
REPLY = "Fixture warning turn completed"
STREAM = "agent_stream"
HISTORY = "fetch_agent_timeline_response"


def provider():
    def emit(**fields):
        print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

    for line in sys.stdin:
        message = json.loads(line)
        match message["method"]:
            case "initialize":
                emit(id=message["id"], result={"userAgent": "codex/0.159.0"})
            case "initialized":
                continue
            case "thread/start" | "thread/resume":
                emit(id=message["id"], result={"thread": {"id": THREAD}})
            case "turn/start":
                assert message["params"]["threadId"] == THREAD
                turn = "warning-fixture-turn"
                emit(id=message["id"], result={"turn": {"id": turn}})
                emit(method="turn/started", params={"threadId": THREAD, "turn": {"id": turn}})
                for thread, warning in (
                    (THREAD, FIRST), (THREAD, FIRST), ("foreign-fixture-thread", FOREIGN), (THREAD, SECOND),
                ):
                    emit(method="warning", params={
                        "threadId": thread, "message": warning, "diagnostic": {"raw": PRIVATE},
                        "stack": [PRIVATE], "providerCode": PRIVATE,
                    })
                emit(method="item/agentMessage/delta", params={
                    "threadId": THREAD, "turnId": turn, "itemId": "fixture-reply", "delta": REPLY,
                })
                emit(method="turn/completed", params={
                    "threadId": THREAD, "turn": {"id": turn, "status": "completed"},
                })
            case _:
                raise AssertionError("Unexpected warning fixture provider request")


class Peer(Wire):
    capture_outbound = {STREAM, HISTORY}

    def __init__(self, listen, token, client, modern):
        self.caps = {"owned_subscriptions": True, "timeline_notifications": modern}
        self.shots = {}
        super().__init__(listen, token, client, capture=[])

    def _send_json(self, frame):
        if frame["type"] == "hello":
            frame = {**frame, "capabilities": self.caps}
        super()._send_json(frame)

    def request(self, kind, reply, **fields):
        request = uuid4().hex
        self.send(kind, requestId=request, **fields)
        return self.receive(reply, request, timeout=15)

    def history(self, name, agent, projection="canonical", **fields):
        page = self.request("fetch_agent_timeline_request", HISTORY, agentId=agent,
                            projection=projection, limit=80, **fields)
        assert page["error"] is None and not page["reset"]
        self.shots[name] = self.capture[-1][1]
        return page

    def live(self, owner):
        for _ in range(40):
            body = self.receive(STREAM, timeout=15)
            assert body["subscriptionId"] == owner
            if body["event"].get("item", {}).get("text") == REPLY:
                events = [frame for _, frame in self.capture if frame["message"]["type"] == STREAM]
                self.shots["live"] = events
                return [frame["message"]["payload"] for frame in events]
        raise AssertionError("Synthetic assistant response did not arrive")


def notifications(items):
    return [item for item in items if item and item.get("type") == "notification"]


def check_views(modern, legacy):
    modern_items = [entry["item"] for entry in modern["entries"]]
    assert notifications(modern_items) == [
        {"type": "notification", "level": "warning", "message": message} for message in (FIRST, SECOND)
    ], "Projected warning count or public shape was wrong"
    assert legacy["entries"] == [entry for entry in modern["entries"] if entry["item"]["type"] != "notification"]
    for key in ("epoch", "window", "startCursor", "endCursor"):
        assert modern[key] == legacy[key], "Presentation changed durable timeline cursors"


def exercise(binary, root):
    home, cwd = root / "home", root / "project"
    home.mkdir(mode=0o700)
    cwd.mkdir()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": sys.executable, "probe": False,
                      "args": ["-B", str(Path(__file__).resolve()), "--provider"],
                      "models": [{"id": "warning-fixture", "label": "Fixture", "isDefault": True}]},
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
        },
    }))
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    def cli(*args):
        proc = subprocess.run([binary, "--home", home, "--json", *args], env=env,
                              capture_output=True, text=True, timeout=25)
        assert proc.returncode == 0, "Synthetic warning fixture command failed"
        return json.loads(proc.stdout)

    def peers(endpoint):
        credential = (home / "runtime/local-credential").read_text().strip()
        return [Peer(endpoint["listen"], credential, client, modern) for modern in (True, False)]

    client = uuid4().hex
    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        workspace = cli("workspace", "create", cwd)["id"]
        agent = cli("rpc", "agent.create", json.dumps({"workspaceId": workspace, "provider": "codex"}))["id"]
        modern, legacy = peers(endpoint)
        with modern, legacy:
            owners = [peer.request("agent.timeline.set_subscription.request",
                                   "agent.timeline.set_subscription.response",
                                   agentIds=[agent])["subscriptionId"] for peer in (modern, legacy)]
            assert owners[0] != owners[1]
            cli("send", agent, "--no-wait", PROMPT)
            live = [peer.live(owner) for peer, owner in zip((modern, legacy), owners, strict=True)]
            items = [[body["event"].get("item") for body in stream] for stream in live]
            assert notifications(items[0]) == [
                {"type": "notification", "level": "warning", "message": message} for message in (FIRST, SECOND)
            ], "Modern live stream did not emit exactly two public warnings"
            assert not notifications(items[1]), "Legacy live stream received a notification"
            assert items[1] == [item for item in items[0] if not item or item.get("type") != "notification"]
            for text in (PROMPT, REPLY):
                matches = [next(body for body in stream if body["event"].get("item", {}).get("text") == text)
                           for stream in live]
                assert (matches[0]["epoch"], matches[0]["seq"]) == (matches[1]["epoch"], matches[1]["seq"])
            assert cli("wait", agent, "--timeout", "20s")["status"] == "idle"
            projected = cli("agent", "logs", agent, "--tail", "10")["items"]
            assert notifications(projected) == notifications(items[0])
            assert not notifications(cli("logs", agent, "--filter", "errors")["items"])
            text = subprocess.run([binary, "--home", home, "logs", agent], env=env,
                                  capture_output=True, text=True, check=True, timeout=25).stdout
            assert [line for line in text.splitlines() if line.startswith("[Warning]")] == [
                f"[Warning] {FIRST}", "[Warning] Fixture warning two"
            ]
            assert all(field not in text for field in ("\x07", PRIVATE, FOREIGN))

            for projection in ("canonical", "projected"):
                check_views(*(peer.history(projection, agent, projection) for peer in (modern, legacy)))
            cursor = {"epoch": live[0][0]["epoch"], "seq": next(
                body["seq"] for body in live[0] if body["event"].get("item", {}).get("text") == PROMPT
            )}
            check_views(*(peer.history("after", agent, direction="after", cursor=cursor)
                          for peer in (modern, legacy)))
            captures = {"modern": modern.shots, "legacy": legacy.shots}
            for view in captures.values():
                view["after_cursor"] = cursor

        restarted = daemon.restart()
        assert restarted["serverId"] == endpoint["serverId"]
        modern, legacy = peers(restarted)
        with modern, legacy:
            check_views(*(peer.history("restart", agent) for peer in (modern, legacy)))
            for name, peer in (("modern", modern), ("legacy", legacy)):
                captures[name]["restart"] = peer.shots["restart"]
                assert captures[name]["restart"]["message"]["payload"]["entries"] == \
                    captures[name]["canonical"]["message"]["payload"]["entries"]
        token = (home / "runtime/local-credential").read_text().strip()
        assert not any(secret in json.dumps(captures) for secret in (token, PRIVATE, FOREIGN)), (
            "Warning payload exposed private or unrelated provider fields"
        )
    return captures


if __name__ == "__main__":
    if sys.argv[1:] == ["--provider", "app-server"]:
        provider()
    else:
        assert len(sys.argv) in (2, 3), "Usage: timeline_notifications_journey.py PILSNER [CAPTURE_JSON]"
        with tempfile.TemporaryDirectory(prefix="pilsner-timeline-notifications-") as directory:
            captured = exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
        if len(sys.argv) == 3:
            with Path(sys.argv[2]).open("x", encoding="utf-8") as output:
                json.dump(captured, output)
        print("PASS: negotiated timeline warning delivery, durable cursors and restart")
