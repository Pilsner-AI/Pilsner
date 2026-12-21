#!/usr/bin/env python3
"""Exercise provider visibility with disposable records and direct loopback sockets."""

from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


CATALOG = "get_providers_snapshot_request"
CATALOG_RESPONSE = "get_providers_snapshot_response"
AGENTS = "fetch_agents_request"
AGENTS_RESPONSE = "fetch_agents_response"
LEGACY = {"codex", "claude", "opencode"}
VIEWS = {
    "missing": (None, False, False),
    "old": ("0.1.44", False, False),
    "explicit": (None, True, True),
    "floor": ("0.1.45", False, True),
    "prerelease": ("0.1.45-beta.4", False, True),
    "old_explicit": ("0.1.44", True, True),
}


class ProviderWire(Wire):
    def __init__(self, listen, token, client_id, version, all_providers, compact):
        self.hello = {"capabilities": {"owned_subscriptions": True}}
        if version is not None:
            self.hello["appVersion"] = version
        if all_providers:
            self.hello["capabilities"]["all_providers"] = True
        if compact:
            self.hello["capabilities"]["compact_provider_snapshots"] = True
        self.frames = {"requests": {}, "replies": {}, "events": {}}
        self.updates = []
        super().__init__(listen, token, client_id)

    def _send_json(self, frame):
        if frame["type"] == "hello":
            frame = {**frame, **self.hello}
            self.frames["requests"]["hello"] = {key: value for key, value in frame.items() if key != "auth"}
        super()._send_json(frame)

    def _read(self, deadline):
        frame = super()._read(deadline)
        if frame.get("message", {}).get("type") == "agent_update":
            self.updates.append(frame)
        return frame

    def call(self, label, kind, reply, **fields):
        request_id = uuid4().hex
        request = {"type": "session", "message": {"type": kind, "requestId": request_id, **fields}}
        self._send_json(request)
        deadline = time.monotonic() + 12
        while True:
            frame = self._read(deadline)
            message = frame.get("message", {})
            body = message.get("payload", {})
            if body.get("requestId") != request_id:
                continue
            assert message["type"] == reply, (label, message["type"])
            self.frames["requests"][label] = request
            self.frames["replies"][label] = frame
            return body

    def agents(self, label, **fields):
        return self.call(label, AGENTS, AGENTS_RESPONSE, scope="active", **fields)

    def wait_update(self, label, agent, subscription):
        deadline = time.monotonic() + 12
        while True:
            for frame in self.updates:
                payload = frame["message"]["payload"]
                if payload.get("subscriptionId") == subscription and payload.get("agent", {}).get("id") == agent:
                    self.frames["events"][label] = frame
                    return payload
            self._read(deadline)


def providers(snapshot):
    return {entry["provider"] for entry in snapshot.get("compactSnapshot", snapshot)["entries"]}


def agent_ids(page):
    return {entry["agent"]["id"] for entry in page["entries"]}


def cursor(page):
    return {"generation": page["sync"]["generation"], "afterSeq": page["sync"]["headSeq"]}


def exercise(binary, root):
    home, checkout = root / "home", root / "project"
    home.mkdir(mode=0o700)
    checkout.mkdir()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {name: {"command": "/bin/false", "probe": False}
                      for name in (*sorted(LEGACY), "pi", "omp", "copilot")},
    }))
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args], env=env,
                                stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20)
        assert result.returncode == 0, f"Synthetic fixture CLI {args[0]} failed"
        return json.loads(result.stdout)

    with FixtureHost(binary, home, env) as host, ExitStack() as sockets:
        listen = host.start()["listen"]
        workspace = cli("workspace", "create", checkout)["id"]

        def create(provider, label):
            return cli("rpc", "agent.create", json.dumps({"workspaceId": workspace,
                       "title": label, "provider": provider}))["id"]

        codex, pi, omp = (create(name, f"Synthetic {name}") for name in ("codex", "pi", "omp"))
        token = (home / "runtime/local-credential").read_text().strip()
        client = uuid4().hex
        views = {}
        for label, (version, flag, inclusive) in VIEWS.items():
            for compact in (False, True):
                case = label + ("_compact" if compact else "_raw")
                wire = sockets.enter_context(ProviderWire(listen, token, client, version, flag, compact))
                views[case] = wire
                snapshot = wire.call("catalog", CATALOG, CATALOG_RESPONSE)
                assert ("compactSnapshot" in snapshot) == compact
                visible = providers(snapshot)
                assert (LEGACY | {"pi", "omp"} <= visible) if inclusive else (visible == LEGACY), case
                if compact:
                    cached = wire.call("cached", CATALOG, CATALOG_RESPONSE, ifNoneMatch=snapshot["snapshotHash"])
                    assert cached["notModified"] is True and cached["snapshotHash"] == snapshot["snapshotHash"], case
                    assert not cached["entries"] and "compactSnapshot" not in cached
                directory = wire.agents("agents")
                assert agent_ids(directory) == ({codex, pi, omp} if inclusive else {codex}), case

        old, modern = views["missing_compact"], views["explicit_compact"]
        old_hash, modern_hash = (wire.frames["replies"]["catalog"]["message"]["payload"]["snapshotHash"]
                                 for wire in (old, modern))
        assert old_hash != modern_hash, "Visibility scopes shared a catalog hash"
        for wire, foreign in ((old, modern_hash), (modern, old_hash)):
            result = wire.call("foreign_hash", CATALOG, CATALOG_RESPONSE, ifNoneMatch=foreign)
            assert not result.get("notModified", False) and "compactSnapshot" in result
        older = old.agents("sync", sync={}, subscribe={})
        newer = modern.agents("sync", sync={}, subscribe={})
        assert agent_ids(older) == {codex} and agent_ids(newer) == {codex, pi, omp}
        assert cursor(older)["generation"] != cursor(newer)["generation"]
        for wire, own, other in ((old, older, newer), (modern, newer, older)):
            reset = wire.agents("foreign_cursor", sync=cursor(other))
            assert reset["sync"]["mode"] == "snapshot" and agent_ids(reset) == agent_ids(own)
            changes = wire.agents("own_cursor", sync=cursor(own))
            assert changes["sync"]["mode"] == "changes" and not agent_ids(changes)
        hidden = create("pi", "Hidden from legacy directory")
        marker = create("codex", "Visible live marker")
        modern.wait_update("pi", hidden, newer["subscriptionId"])
        for wire, seen in ((old, older), (modern, newer)):
            event = wire.wait_update("codex", marker, seen["subscriptionId"])
            assert event["generation"] == cursor(seen)["generation"]
        assert not any(frame["message"]["payload"].get("agent", {}).get("id") == hidden
                       for frame in old.updates), "Legacy socket received a Pi directory update"
        captures = {label: wire.frames for label, wire in views.items()}
        assert token not in json.dumps(captures)
        return captures


if __name__ == "__main__":
    assert len(sys.argv) in (2, 3), "Usage: provider_visibility_journey.py PILSNER [CAPTURE_JSON]"
    with tempfile.TemporaryDirectory(prefix="pilsner-provider-visibility-") as directory:
        captures = exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
    if len(sys.argv) == 3:
        with Path(sys.argv[2]).open("x", encoding="utf-8") as output:
            json.dump(captures, output)
    print("PASS: provider visibility, catalog caching and socket-local agent discovery")
