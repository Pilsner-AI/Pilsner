#!/usr/bin/env python3
"""Exercise negotiated agent discovery against two plain, direct WebSockets."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


class DirectoryWire(Wire):
    capture_outbound = {"agent_update"}

    def __init__(self, listen, token, client_id, *, background_agents):
        self.capabilities = {"owned_subscriptions": True}
        if background_agents:
            self.capabilities["background_agents"] = True
        super().__init__(listen, token, client_id, capture=[])

    def _send_json(self, frame):
        if frame["type"] == "hello":
            frame = {**frame, "capabilities": self.capabilities}
        super()._send_json(frame)

    def call(self, kind, reply, **fields):
        request = uuid4().hex
        self.send(kind, requestId=request, **fields)
        return self.receive(reply, request, timeout=10)

    def fetch(self, **fields):
        return self.call("fetch_agents_request", "fetch_agents_response", scope="active", **fields)

    def all_pages(self, **fields):
        cursor = None
        all_ids = []
        cursors = set()
        for _ in range(16):
            page = self.fetch(page={"limit": 1, **({"cursor": cursor} if cursor else {})}, **fields)
            all_ids.extend(ids(page))
            assert len(page["entries"]) <= 1
            cursor = page["pageInfo"].get("nextCursor")
            if not cursor:
                assert len(set(all_ids)) == len(all_ids), "Agent repeated across pages"
                return set(all_ids)
            assert cursor not in cursors, "Directory reused a pagination cursor"
            cursors.add(cursor)
        raise AssertionError("Agent directory did not finish paging")

    def update(self, expected, subscription):
        for _ in range(16):
            body = self.receive("agent_update", timeout=10)
            if body.get("subscriptionId") == subscription and body.get("agent", {}).get("id") == expected:
                return body
        raise AssertionError("Expected owned directory update")

    def updated_ids(self, subscription):
        return {
            payload.get("agent", {}).get("id")
            for _, frame in self.capture
            if (payload := frame["message"]["payload"]).get("subscriptionId") == subscription
        }


def ids(page):
    return [item["agent"]["id"] for item in page["entries"]]


def sync_cursor(reply):
    return {"generation": reply["sync"]["generation"], "afterSeq": reply["sync"]["headSeq"]}


def exercise(binary, root):
    home, foreground_dir, background_dir = (root / name for name in ("home", "foreground", "background"))
    for path in (home, foreground_dir, background_dir):
        path.mkdir(mode=0o700)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": "/bin/false", "probe": False},
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
        },
    }))
    env = {
        "HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2",
    }

    def cli(*args):
        reply = subprocess.run(
            [binary, "--home", home, "--json", *args], env=env, stdin=subprocess.DEVNULL,
            capture_output=True, text=True, timeout=20,
        )
        assert reply.returncode == 0, f"Synthetic fixture CLI {args[0]} failed"
        return json.loads(reply.stdout)

    def create(workspace, title, *, background=False):
        body = {"workspaceId": workspace, "title": title, "provider": "codex", "background": background}
        return cli("rpc", "agent.create", json.dumps(body))["id"]

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        foreground = cli("workspace", "create", foreground_dir)["id"]
        background = cli("workspace", "create", background_dir, "--background")["id"]
        normal = create(foreground, "Visible agent")
        normal_two = create(foreground, "Another visible agent")
        hidden = create(foreground, "Individually background", background=True)
        workspace_agent = create(background, "Agent in background workspace")
        double_background = create(background, "Background agent in background workspace", background=True)
        public = {normal, normal_two}
        compatibility = public | {workspace_agent}
        inclusive = compatibility | {hidden, double_background}

        token = (home / "runtime/local-credential").read_text().strip()
        client_id = uuid4().hex
        with DirectoryWire(endpoint["listen"], token, client_id, background_agents=False) as old, \
             DirectoryWire(endpoint["listen"], token, client_id, background_agents=True) as modern:
            for wire in (old, modern):
                assert wire.all_pages() == public
                assert wire.all_pages(includeBackground=False) == public
                explicit = wire.call("fetch_agent_request", "fetch_agent_response", agentId=hidden)
                assert explicit["agent"]["id"] == hidden, "Exact ID fetch lost a background agent"

            for options in ({"includeBackground": True}, {"filter": {"includeBackground": True}}):
                assert old.all_pages(**options) == compatibility, "Legacy socket exposed individually background agents"
                assert modern.all_pages(**options) == inclusive, "Modern socket lost background agents"
            assert old.all_pages(includeBackground=True, background_agents=True) == compatibility, (
                "Request-supplied background flag overrode socket negotiation"
            )
            assert modern.all_pages(background_agents=True) == public, (
                "Request-supplied background flag overrode the discovery filter"
            )

            old_snapshot = old.fetch(includeBackground=True, sync={}, subscribe={})
            modern_snapshot = modern.fetch(includeBackground=True, sync={}, subscribe={})
            old_cursor, modern_cursor = sync_cursor(old_snapshot), sync_cursor(modern_snapshot)
            old_sub, modern_sub = old_snapshot["subscriptionId"], modern_snapshot["subscriptionId"]
            assert set(ids(old_snapshot)) == compatibility and set(ids(modern_snapshot)) == inclusive
            assert old_cursor["generation"] != modern_cursor["generation"], (
                "Different visibility views shared a sequenced directory generation"
            )
            assert old_sub != modern_sub, "Same client ID reused live subscription ownership"

            for wire, own, other, expected in (
                (old, old_cursor, modern_cursor, compatibility),
                (modern, modern_cursor, old_cursor, inclusive),
            ):
                changes = wire.fetch(includeBackground=True, sync=own)
                assert changes["sync"]["mode"] == "changes" and not ids(changes)
                reset = wire.fetch(includeBackground=True, sync=other)
                assert reset["sync"]["mode"] == "snapshot", "Foreign visibility cursor did not reset"
                assert reset["sync"]["generation"] == own["generation"]
                assert set(ids(reset)) == expected

            live_hidden = create(foreground, "New background agent", background=True)
            live_workspace = create(background, "New workspace background agent")
            live_foreground = create(foreground, "Live foreground marker")
            for wire, sub, cursor in ((old, old_sub, old_cursor), (modern, modern_sub, modern_cursor)):
                event = wire.update(live_foreground, sub)
                assert event["seq"] > cursor["afterSeq"]
                assert event["generation"] == cursor["generation"]
                assert live_workspace in wire.updated_ids(sub)
            assert live_hidden not in old.updated_ids(old_sub)
            assert live_hidden in modern.updated_ids(modern_sub)

            # A release from a different physical socket does not own this subscription.
            old.call("subscription.release.request", "subscription.release.response", subscriptionId=modern_sub)
            still_live = create(foreground, "Still live after foreign release")
            modern.update(still_live, modern_sub)
            modern.call("subscription.release.request", "subscription.release.response", subscriptionId=modern_sub)
            after_release = create(foreground, "Released subscription marker")
            old.update(after_release, old_sub)
            refreshed = modern.fetch(includeBackground=True, sync={})
            assert after_release in ids(refreshed) and live_hidden in ids(refreshed)
            assert after_release not in modern.updated_ids(modern_sub), "Released subscription still delivered updates"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-background-visibility-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
    print("PASS: socket-local background discovery, pagination, generations, live updates and release")
