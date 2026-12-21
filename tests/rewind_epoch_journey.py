#!/usr/bin/env python3
"""Compare the modern and legacy epochs of one confirmed conversation rewind."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

KEEP = "Keep this fixture turn"
RETIRE = "Rewind from this fixture turn"
LAST = "Retire this fixture turn too"
FOLLOW = "Continue after the fixture rewind"
HISTORY = "fetch_agent_timeline_response"
OPERATIONS = {"agent.timeline.rewind", "agent.timeline.replacement"}
SEARCH = "agent.timeline.search"
PROMPTS = "agent.timeline.list_prompts"
FORK = "agent.fork_context"
SUBSCRIBE = "agent.timeline.set_subscription"


class TimelineWire(Wire):
    capture_outbound = {HISTORY, "agent_stream", *OPERATIONS,
                        *(kind + ".response" for kind in (SEARCH, PROMPTS, FORK, SUBSCRIBE))}

    def __init__(self, listen, credential, client, modern):
        self.capabilities = {
            "owned_subscriptions": True,
            ("timeline_rewind_operations" if modern else "timeline_replacement_invalidation"): True,
        }
        super().__init__(listen, credential, client, capture=[])

    def _send_json(self, frame):
        if frame["type"] == "hello":
            frame = {**frame, "capabilities": self.capabilities}
        super()._send_json(frame)

    def call(self, kind, reply, **fields):
        request = uuid4().hex
        self.send(kind, requestId=request, **fields)
        return self.receive(reply, request, timeout=15)

    def observed(self, kind, name, shots, **fields):
        reply = kind + ".response"
        payload = self.call(kind + ".request", reply, **fields)
        return self.capture_frame(name, reply, payload, shots)

    def history(self, name, agent, shots, *, direction="tail", cursor=None):
        result = self.call("fetch_agent_timeline_request", HISTORY, agentId=agent,
                           projection="projected", direction=direction, limit=160,
                           **({"cursor": cursor} if cursor else {}))
        assert result["error"] is None, "Timeline read failed"
        self.capture_frame(name, HISTORY, result, shots)
        return result

    def capture_frame(self, name, kind, payload, shots):
        frame = next(frame for _, frame in reversed(self.capture)
                     if frame["message"]["type"] == kind and frame["message"]["payload"] == payload)
        shots[name] = frame
        return payload

    def live_prompt(self, prompt):
        for _ in range(40):
            item = self.receive("agent_stream", timeout=15)
            if item.get("event", {}).get("item", {}).get("text") == prompt:
                return item
        raise AssertionError("Expected a synthetic prompt in the owned stream")


def texts(page):
    return [entry.get("item", {}).get("text") for entry in page["entries"]]


def check_active(page, continuation=False):
    expected = [KEEP, *(("Fixture response: " + KEEP,) if not continuation else (FOLLOW,))]
    assert all(text in texts(page) for text in expected)
    assert all(text not in texts(page) for subject in (RETIRE, LAST)
               for text in (subject, "Fixture response: " + subject))


def check_fork_and_search(peer, shot, agent, tail, other_epoch, retired_message_id):
    view_epoch = tail["epoch"]
    search = peer.observed(SEARCH, "search", shot, agentId=agent, query=KEEP)
    assert search["error"] is None and search["agentId"] == agent
    assert search["locations"], "Retained prompt was not found"
    assert search["epoch"] == view_epoch, "Search response used the wrong view epoch"
    retired = peer.observed(SEARCH, "search_retired", shot, agentId=agent, query=RETIRE)
    assert retired["error"] is None and retired["epoch"] == view_epoch and not retired["locations"]

    prompts = peer.observed(PROMPTS, "list_prompts", shot, agentId=agent)
    assert prompts["error"] is None and prompts["agentId"] == agent and prompts["epoch"] == view_epoch
    assert [item["preview"] for item in prompts["prompts"]] == [KEEP], "Prompt list retained retired text"

    retained = next(entry for entry in tail["entries"] if entry["item"].get("text") == "Fixture response: " + KEEP)
    cursor = {"epoch": view_epoch, "seq": retained["seqEnd"]}
    shot["fork_cursor"] = cursor
    accepted = peer.observed(FORK, "fork_context", shot, agentId=agent, boundaryCursor=cursor)
    assert accepted["error"] is None and accepted["boundaryCursor"] == cursor, "Retained fork boundary was rejected"
    assert accepted["itemCount"] > 0 and accepted["attachment"]["contextKind"] == "chat_history"
    text = accepted["attachment"]["text"]
    assert f"[User] {KEEP}" in text and f"[Assistant] Fixture response: {KEEP}" in text
    assert all(prompt not in text for prompt in (RETIRE, LAST))

    foreign = {**cursor, "epoch": other_epoch}
    shot["fork_stale_cursor"] = foreign
    refused = peer.observed(FORK, "fork_stale", shot, agentId=agent, boundaryCursor=foreign)
    assert refused["error"] and refused["attachment"] is None and refused["itemCount"] == 0
    dereferenced = peer.observed(FORK, "fork_retired", shot, agentId=agent, boundaryMessageId=retired_message_id)
    assert dereferenced["error"] and dereferenced["attachment"] is None and dereferenced["itemCount"] == 0


def check_subscription_cursors(peer, shot, agent, other_epoch):
    tail = peer.history("subscription_tail", agent, shot)
    current = tail["endCursor"]
    foreign = {**current, "epoch": other_epoch}
    shot["subscribe_cursor"] = current
    shot["subscribe_stale_cursor"] = foreign
    for name, cursor, status in (("subscribe_stale", foreign, "behind"), ("subscribe_fresh", current, "current")):
        response = peer.observed(SUBSCRIBE, name, shot, agentIds=[agent], cursors={agent: cursor})
        assert response["timelines"] == {agent: status}, "Subscription cursor crossed timeline views"
        if status == "current":
            assert response["agents"][agent]["id"] == agent
        else:
            assert response["agents"] == {}
        peer.call("subscription.release.request", "subscription.release.response", subscriptionId=response["subscriptionId"])


def exercise(binary, root):
    home, checkout = root / "home", root / "project"
    home.mkdir(mode=0o700)
    checkout.mkdir(mode=0o700)
    provider = Path(__file__).with_name("rewind_provider.py").resolve()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {"command": sys.executable, "args": ["-B", str(provider), str(home)], "probe": False,
                      "models": [{"id": "rewind-fixture", "label": "Fixture model", "isDefault": True}],
                      "defaultModel": "rewind-fixture"},
        },
    }))
    env = {
        "HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2",
    }

    def cli(*args):
        result = subprocess.run(
            [binary, "--home", home, "--json", *args], env=env, cwd=checkout,
            capture_output=True, text=True, timeout=35,
        )
        assert result.returncode == 0, f"Synthetic fixture CLI {args[0]} failed"
        return json.loads(result.stdout)

    def prompt(agent, text):
        cli("send", agent, "--no-wait", text)
        assert cli("wait", agent, "--timeout", "20s")["status"] == "idle"

    def native_actions():
        return [item["method"] for line in (home / "native-events.jsonl").read_text().splitlines()
                if (item := json.loads(line))["method"] in ("thread/fork", "thread/rollback")]

    captures = {"modern": {}, "legacy": {}}
    client = uuid4().hex
    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        workspace = cli("workspace", "create", checkout)["id"]
        agent = cli("rpc", "agent.create", json.dumps({"workspaceId": workspace, "provider": "codex"}))["id"]
        for text in (KEEP, RETIRE, LAST):
            prompt(agent, text)

        def connect(current, modern):
            token = (home / "runtime/local-credential").read_text().strip()
            return TimelineWire(current["listen"], token, client, modern)

        with connect(endpoint, True) as modern, connect(endpoint, False) as legacy:
            peers = {"modern": modern, "legacy": legacy}
            subs, initial = {}, {}
            for name, peer in peers.items():
                sub = peer.call("agent.timeline.set_subscription.request",
                                "agent.timeline.set_subscription.response", agentIds=[agent])
                subs[name] = sub["subscriptionId"]
                initial[name] = peer.history("initial", agent, captures[name])
                assert {KEEP, RETIRE, LAST} <= set(texts(initial[name]))
            assert subs["modern"] != subs["legacy"], "Same client ID shared timeline ownership"
            epoch = initial["modern"]["epoch"]
            assert initial["legacy"]["epoch"] == epoch
            target = next(row for row in initial["modern"]["entries"] if row["item"].get("text") == RETIRE)
            message_id = target["item"]["messageId"]
            assert message_id == f"prompt:{target['seqStart']}"

            rewind = {"agentId": agent, "mode": "conversation", "messageId": message_id,
                      "idempotencyKey": uuid4().hex}
            receipt = modern.call("agent.rewind.request", "agent.rewind.response", **rewind)
            assert receipt["ok"] is True and receipt["error"] is None, "Synthetic rewind failed"
            expected_epochs = {"modern": epoch, "legacy": epoch + ".r1"}
            retirement = modern.receive("agent.timeline.rewind", timeout=15)
            replacement = legacy.receive("agent.timeline.replacement", timeout=15)
            assert retirement["epoch"] == epoch and retirement["retireFromSeq"] == target["seqStart"]
            assert retirement["seq"] > initial["modern"]["endCursor"]["seq"]
            assert replacement["epoch"] == expected_epochs["legacy"], (
                "Legacy replacement did not advance the epoch suffix"
            )
            for name, kind, frame in (("modern", "agent.timeline.rewind", retirement),
                                      ("legacy", "agent.timeline.replacement", replacement)):
                assert frame["agentId"] == agent and frame["subscriptionId"] == subs[name]
                peers[name].capture_frame("transition", kind, frame, captures[name])

            def other_epoch(name):
                return expected_epochs["legacy" if name == "modern" else "modern"]

            for name, peer in peers.items():
                shot = captures[name]
                view_epoch = expected_epochs[name]
                tail = peer.history("tail", agent, shot)
                assert tail["epoch"] == view_epoch and not tail["reset"]
                check_active(tail)
                if name == "modern":
                    assert tail["retirements"] == [
                        {"seq": retirement["seq"], "retireFromSeq": target["seqStart"]},
                    ]
                else:
                    assert "retirements" not in tail

                previous = initial[name]["endCursor"]
                stale = {**previous, "epoch": expected_epochs["legacy"]} if name == "modern" else previous
                shot["stale_cursor"] = stale
                reset = peer.history("stale_after", agent, shot, direction="after", cursor=stale)
                assert reset["reset"] and reset["staleCursor"] and reset["epoch"] == view_epoch
                check_active(reset)

                keep = next(entry for entry in tail["entries"] if entry["item"].get("text") == KEEP)
                after = {"epoch": view_epoch, "seq": keep["seqEnd"]}
                shot["after_cursor"] = after
                newer = peer.history("valid_after", agent, shot, direction="after", cursor=after)
                assert not newer["reset"] and newer["epoch"] == view_epoch
                assert KEEP not in texts(newer) and "Fixture response: " + KEEP in texts(newer)
                before = {"epoch": view_epoch, "seq": retirement["seq"]}
                shot["before_cursor"] = before
                older = peer.history("valid_before", agent, shot, direction="before", cursor=before)
                assert not older["reset"] and older["epoch"] == view_epoch
                check_active(older)
                check_fork_and_search(peer, shot, agent, tail, other_epoch(name), message_id)
                for page in (tail, reset, newer, older):
                    for key in ("startCursor", "endCursor"):
                        assert page[key] is None or page[key]["epoch"] == view_epoch

            replay = modern.call("agent.rewind.request", "agent.rewind.response", **rewind)
            assert replay["requestId"] != receipt["requestId"]
            assert replay["ok"] is True and replay["error"] is None
            assert native_actions() == ["thread/fork", "thread/rollback"]
            prompt(agent, FOLLOW)
            for name, peer in peers.items():
                entry = peer.live_prompt(FOLLOW)
                assert entry["epoch"] == expected_epochs[name] and entry["seq"] > retirement["seq"]
                assert entry["subscriptionId"] == subs[name]
                peer.capture_frame("follow", "agent_stream", entry, captures[name])
                assert sum(frame["message"]["type"] in OPERATIONS for _, frame in peer.capture) == 1
                check_subscription_cursors(peer, captures[name], agent, other_epoch(name))

        server = endpoint["serverId"]
        endpoint = host.restart()
        assert endpoint["serverId"] == server
        with connect(endpoint, True) as modern, connect(endpoint, False) as legacy:
            for name, peer in (("modern", modern), ("legacy", legacy)):
                restarted = peer.history("restart", agent, captures[name])
                assert restarted["epoch"] == expected_epochs[name]
                check_active(restarted, continuation=True)
            replay = modern.call("agent.rewind.request", "agent.rewind.response", **rewind)
            assert replay["ok"] is True
            assert native_actions() == ["thread/fork", "thread/rollback"]
        credential = (home / "runtime/local-credential").read_text().strip()
        assert credential not in json.dumps(captures)
    return captures


if __name__ == "__main__":
    assert len(sys.argv) in (2, 3), "Usage: rewind_epoch_journey.py PILSNER [CAPTURE_JSON]"
    with tempfile.TemporaryDirectory(prefix="pilsner-rewind-epoch-") as directory:
        frames = exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
    if len(sys.argv) == 3:
        with Path(sys.argv[2]).open("x", encoding="utf-8") as stream:
            json.dump(frames, stream)
    print("PASS: socket-local rewind epochs, timeline queries, fork boundaries, cursor resets and replay")
