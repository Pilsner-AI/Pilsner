#!/usr/bin/env python3
"""Check negotiated mode icons on separate physical sockets with one client ID."""

from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

GET = "get_providers_snapshot_request"
SNAPSHOT = "get_providers_snapshot_response"
UPDATE = "providers_snapshot_update"
MODES = "list_provider_modes_response"
ACK = "session.events.set_subscription.response"


class Peer(Wire):
    capture_outbound = {SNAPSHOT, UPDATE, MODES}

    def __init__(self, endpoint, token, client, modern, compact):
        self.caps = {"all_providers": True, "custom_mode_icons": modern, "owned_subscriptions": True,
                     "compact_provider_snapshots": compact}
        super().__init__(endpoint, token, client, capture=[])

    def _send_json(self, frame):
        if frame["type"] == "hello":
            frame = {**frame, "capabilities": self.caps}
        super()._send_json(frame)

    def call(self, action, reply, **fields):
        request = uuid4().hex
        self.send(action, requestId=request, **fields)
        return self.receive(reply, request, timeout=15)

    def shot(self, kind, payload, label, evidence):
        evidence[label] = next(frame for _, frame in reversed(self.capture)
                               if frame["message"]["type"] == kind and frame["message"]["payload"] == payload)


def provider_modes(payload):
    entries = payload.get("compactSnapshot", payload)["entries"]
    codex, = (entry for entry in entries if entry["provider"] == "codex")
    return codex["modes"]


def check_modes(modes, icon):
    selected = {mode["id"]: mode for mode in modes}
    assert selected["lookout"]["icon"] == icon
    assert selected["caution"]["icon"] == "ShieldAlert"
    assert selected["plain"].get("icon") is None
    assert {key: selected[key]["label"] for key in ("lookout", "caution", "plain")} == {
        "lookout": "Lookout fixture", "caution": "Caution fixture", "plain": "Plain fixture",
    }


def exercise(binary, root):
    home = root / "home"
    home.mkdir(mode=0o700)
    config_path = home / "config.json"
    providers = {name: {"disabled": True, "probe": False}
                 for name in ("claude", "copilot", "omp", "opencode", "pi")}
    profiles = providers | {
        "codex": {
            "command": "/bin/false", "probe": False,
            "modes": [
                {"id": "lookout", "label": "Lookout fixture", "icon": "Telescope"},
                {"id": "caution", "label": "Caution fixture", "icon": "ShieldAlert"},
                {"id": "plain", "label": "Plain fixture"},
            ],
        },
    }

    def config():
        config_path.write_text(json.dumps({"listen": "127.0.0.1:0", "providers": profiles}))

    config()
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    shots = {view: {} for view in ("modern", "legacy")}
    with FixtureHost(binary, home, env) as daemon, ExitStack() as sockets:
        endpoint = daemon.start()["listen"]
        token = (home / "runtime/local-credential").read_text().strip()
        client = uuid4().hex
        peers = {
            (view, compact): sockets.enter_context(Peer(endpoint, token, client, view == "modern", compact))
            for view in shots for compact in (False, True)
        }
        hashes, subs = {}, {}
        for view, evidence in shots.items():
            raw, compact = peers[view, False], peers[view, True]
            expected = "Telescope" if view == "modern" else "ShieldCheck"
            snapshot = raw.call(GET, SNAPSHOT)
            check_modes(provider_modes(snapshot), expected)
            raw.shot(SNAPSHOT, snapshot, "raw", evidence)
            dedicated = raw.call("list_provider_modes_request", MODES, provider="codex")
            check_modes(dedicated["modes"], expected)
            raw.shot(MODES, dedicated, "modes", evidence)
            packed = compact.call(GET, SNAPSHOT)
            check_modes(provider_modes(packed), expected)
            assert packed["entries"] == []
            hashes[view] = packed["snapshotHash"]
            assert isinstance(hashes[view], str) and hashes[view]
            compact.shot(SNAPSHOT, packed, "compact", evidence)
            reuse = compact.call(GET, SNAPSHOT, ifNoneMatch=hashes[view])
            assert reuse["notModified"] is True and "compactSnapshot" not in reuse
            compact.shot(SNAPSHOT, reuse, "reuse", evidence)
            for wire in (raw, compact):
                result = wire.call("session.events.set_subscription.request", ACK, events=[UPDATE])
                subs[wire] = result["subscriptionId"]

        assert hashes["modern"] != hashes["legacy"]
        for view, other in (("modern", "legacy"), ("legacy", "modern")):
            wire = peers[view, True]
            cross = wire.call(GET, SNAPSHOT, ifNoneMatch=hashes[other])
            assert cross["snapshotHash"] == hashes[view] and "compactSnapshot" in cross
            wire.shot(SNAPSHOT, cross, "cross_hash", shots[view])

        profiles["codex"]["modes"][0]["icon"] = "Binoculars"
        config()
        reload = subprocess.run([binary, "--home", home, "--json", "daemon", "reload"], env=env,
                                capture_output=True, text=True, timeout=20)
        assert reload.returncode == 0 and json.loads(reload.stdout)["reloaded"], "Synthetic icon edit did not reload"
        for view, evidence in shots.items():
            expected = "Binoculars" if view == "modern" else "ShieldCheck"
            for compact in (False, True):
                wire = peers[view, compact]
                live = wire.receive(UPDATE, timeout=15)
                assert live["subscriptionId"] == subs[wire]
                check_modes(provider_modes(live), expected)
                wire.shot(UPDATE, live, "live" if compact else "live_raw", evidence)
                if compact:
                    changed = wire.call(GET, SNAPSHOT, ifNoneMatch=hashes[view])
                    assert "compactSnapshot" in changed and changed["snapshotHash"] != hashes[view]
                    check_modes(provider_modes(changed), expected)
                    wire.shot(SNAPSHOT, changed, "changed_compact", evidence)

        for key in ("raw", "compact", "modes", "live", "live_raw", "changed_compact"):
            modern = shots["modern"][key]["message"]["payload"]
            old = shots["legacy"][key]["message"]["payload"]
            extract = (lambda value: value["modes"]) if key == "modes" else provider_modes
            modern = [{**row, **({"icon": "ShieldCheck"} if row["id"] == "lookout" else {})}
                      for row in extract(modern)]
            assert modern == extract(old), "Legacy projection changed more than the unfamiliar icon"
        assert token not in json.dumps(shots)
    return shots


if __name__ == "__main__":
    assert len(sys.argv) in (2, 3), "Usage: mode_icons_journey.py PILSNER [CAPTURE_JSON]"
    with tempfile.TemporaryDirectory(prefix="pilsner-mode-icons-") as directory:
        evidence = exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
    if len(sys.argv) == 3:
        with Path(sys.argv[2]).open("x", encoding="utf-8") as stream:
            json.dump(evidence, stream)
    print("PASS: negotiated raw and compact mode icons, hash isolation and live reload")
