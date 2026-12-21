#!/usr/bin/env python3
"""A provider edit must invalidate an older in-flight catalog discovery."""

import json
import os
from pathlib import Path
import sys
import tempfile
import time
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_provider_journey import PRIVATE, PROBE
from mcp_voice_journey import Wire

GET = "get_providers_snapshot_request"
REFRESH = "refresh_providers_snapshot_request"
UPDATE = "providers_snapshot_update"
SETTING = "set_daemon_config_request"
STALE = "Provider configuration changed; retry the request"


def disabled(snapshot):
    entries = [row for row in snapshot["entries"] if row["provider"] == "codex"]
    assert len(entries) == 1 and entries[0]["enabled"] is False, "Snapshot did not disable Codex"


class AuditedWire(Wire):
    def __init__(self, listen, credential, secrets):
        self.secrets = (*secrets, credential)
        self.updates = []
        super().__init__(listen, credential, str(uuid4()))

    def _send_json(self, frame):
        if frame["type"] == "hello":
            frame["capabilities"] = {"owned_subscriptions": True}
        super()._send_json(frame)

    def _read(self, deadline):
        frame = super()._read(deadline)
        body = json.dumps(frame)
        assert all(secret not in body for secret in self.secrets), "Catalog wire exposed private values"
        message = frame.get("message", {})
        if message.get("type") == UPDATE:
            self.updates.append(message["payload"])
        return frame


def request(wire, kind, *, response=None, **fields):
    request_id = str(uuid4())
    wire.send(kind, requestId=request_id, **fields)
    return wire.receive(response or kind.replace("request", "response"), request_id, timeout=15)


def exercise(binary, root):
    home = root / "home"
    home.mkdir(mode=0o700)
    path = root / f"{PRIVATE}-probe"
    started, release = root / "started", root / "release"
    log = root / "probes"
    gate = '''        started = Path(os.environ["PROBE_STARTED"])
        started.touch()
        deadline = time.monotonic() + 12
        while not Path(os.environ["PROBE_RELEASE"]).exists():
            if time.monotonic() >= deadline:
                sys.exit(3)
            time.sleep(.01)
'''
    hook = '    if method == "initialize":\n'
    assert PROBE.count(hook) == 1
    path.write_text(f"#!{sys.executable}\nimport time\n" + PROBE.replace(hook, hook + gate))
    path.chmod(0o700)
    providers = {name: {"disabled": True, "probe": False}
                 for name in ("claude", "copilot", "omp", "opencode", "pi")}
    providers["codex"] = {"command": str(path), "args": [PRIVATE], "probe": True, "env": {
        "PROBE_LOG": str(log), "PROBE_STARTED": str(started),
        "PROBE_RELEASE": str(release), "PRIVATE_ENV": PRIVATE,
    }}
    (home / "config.json").write_text(json.dumps({"listen": "127.0.0.1:0", "providers": providers}))
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    def probes():
        return len(log.read_text().splitlines()) if log.is_file() else 0

    with FixtureHost(binary, home, env) as daemon:
        listen = daemon.start()["listen"]
        unregistered = root / "unregistered"
        unregistered.mkdir()
        credential = (home / "runtime/local-credential").read_text().strip()
        with AuditedWire(listen, credential, (PRIVATE, str(root))) as getter, \
                AuditedWire(listen, credential, (PRIVATE, str(root))) as editor:
            assert editor.server_info.get("features", {}).get("pilsnerDaemonSettings") is True
            subscription = request(editor, "session.events.set_subscription.request", events=[UPDATE])
            assert subscription.get("subscriptionId"), "Owner did not obtain a catalog subscription"
            assert probes() == 0, "Daemon started an unsolicited probe"
            for fields in ({"cwd": str(unregistered)}, {"cwd": 17}, {"providers": "codex"}):
                failure = request(getter, REFRESH, response="rpc_error", **fields)
                assert failure["requestType"] == REFRESH
                assert failure["code"] == "provider_catalog_unavailable"
            assert probes() == 0, "An invalid refresh started a provider"
            waiting = str(uuid4())
            getter.send(GET, requestId=waiting)
            try:
                deadline = time.monotonic() + 5
                while not started.exists():
                    assert time.monotonic() < deadline, "Catalog GET did not start a probe"
                    time.sleep(.01)
                assert probes() == 1
                edited = request(editor, SETTING, config={"providers": {"codex": {"enabled": False}}})
                assert edited["config"]["providers"]["codex"]["enabled"] is False
                if not editor.updates:
                    editor.receive(UPDATE, timeout=5)
                assert editor.updates, "Edit did not publish a cached catalog update"
                for payload in editor.updates:
                    assert payload.get("subscriptionId") == subscription["subscriptionId"]
                    disabled(payload)
                assert probes() == 1, "Cached update launched another probe"
            finally:
                release.touch()
            failure = getter.receive("rpc_error", waiting, timeout=15)
            assert failure["requestType"] == GET and failure["code"] == "provider_catalog_changed"
            assert failure["error"] == STALE, "Older discovery did not return a retry error"

            release.unlink()
            started.unlink()
            enabled = request(editor, SETTING, config={"providers": {"codex": {"enabled": True}}})
            assert enabled["config"]["providers"]["codex"]["enabled"] is True
            got_ack = request(getter, REFRESH, providers=["codex"])
            assert got_ack["acknowledged"] is True
            try:
                deadline = time.monotonic() + 5
                while not started.exists():
                    assert time.monotonic() < deadline, "Valid refresh did not start a provider"
                    time.sleep(.01)
                request(getter, "ping", response="pong")
                assert not release.exists(), "Acknowledgement or ping waited for the blocked provider"
                edited = request(editor, SETTING, config={"providers": {"codex": {"enabled": False}}})
                assert edited["config"]["providers"]["codex"]["enabled"] is False
                editor.updates.clear()
            finally:
                release.touch()

            disabled(request(getter, GET))
            request(editor, "ping", response="pong")
            try:
                editor.receive(UPDATE, timeout=.25)
            except TimeoutError:
                pass
            for payload in editor.updates:
                disabled(payload)
            assert not getter.updates, "Unsubscribed owner received a catalog update"
            assert probes() == 2, "Disabled provider was probed again"
    print("PASS: concurrent provider disable publishes cached inventory and rejects stale discovery")


if __name__ == "__main__":
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="daemon-catalog-race-") as folder:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(folder).resolve())
