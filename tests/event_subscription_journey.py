#!/usr/bin/env python3
"""Exercise admission and physical-socket ownership of daemon events."""

from contextlib import ExitStack
import json
import os
from pathlib import Path
import sys
import tempfile
import time
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


SET = "session.events.set_subscription.request"
ACK = "session.events.set_subscription.response"
RELEASE = "subscription.release.request"
UPDATE = "providers_snapshot_update"
CONFIG = "status.daemon_config_changed"
INVALID = {
    "invalid_missing": {},
    "invalid_non_array": {"events": UPDATE},
    "invalid_notifications": {"events": [UPDATE], "notifications": "true"},
}

FILTERED = {
    "filtered_non_string": [False, UPDATE],
    "filtered_unknown": ["fixture.unknown", UPDATE],
}


def envelope(message):
    return {"type": "session", "message": message}


class EventWire(Wire):
    def __init__(self, listen, token, client, *, owned):
        self.capabilities = {"explicit_event_subscriptions": True}
        if owned:
            self.capabilities["owned_subscriptions"] = True
        self.owned = owned
        self.events = []
        super().__init__(listen, token, client)

    def _send_json(self, frame):
        if frame["type"] == "hello":
            frame = {**frame, "capabilities": self.capabilities}
        super()._send_json(frame)

    def _read(self, deadline):
        frame = super()._read(deadline)
        message = frame.get("message", {})
        if message.get("type") == UPDATE or (
            message.get("type") == "status" and message.get("payload", {}).get("status") == "daemon_config_changed"
        ):
            self.events.append(frame)
        return frame

    def correlated(self, kind, **fields):
        request_id = uuid4().hex
        body = {"type": kind, "requestId": request_id, **fields}
        self._send_json(envelope(body))
        deadline = time.monotonic() + 15
        while True:
            frame = self._read(deadline)
            value = frame.get("message", {}).get("payload", {})
            if value.get("requestId") == request_id:
                return envelope(body), frame

    def record(self, shots, label, kind, **fields):
        sent, result = self.correlated(kind, **fields)
        shots["requests"][label], shots["replies"][label] = sent, result
        return result["message"]

    def subscribe(self, shots, label, **fields):
        result = self.record(shots, label, SET, **fields)
        assert result["type"] == ACK, "Valid subscription was rejected"
        subscription = result["payload"].get("subscriptionId")
        assert isinstance(subscription, str) and subscription, "Missing subscription acknowledgement ID"
        return subscription

    def wait_events(self, expected):
        deadline = time.monotonic() + 15
        while len(self.events) < expected:
            self._read(deadline)
        assert len(self.events) == expected, "Unexpected duplicate event"
        events, self.events = self.events, []
        return events


def categorize(frame):
    message = frame["message"]
    kind = UPDATE if message["type"] == UPDATE else CONFIG
    return kind, message["payload"].get("subscriptionId")


def exercise(binary, root):
    home = root / "home"
    home.mkdir(mode=0o700)
    providers = {name: {"disabled": True, "probe": False}
                 for name in ("claude", "copilot", "omp", "opencode", "pi")}
    providers["codex"] = {"command": "/bin/false", "probe": False}
    (home / "config.json").write_text(json.dumps({"listen": "127.0.0.1:0", "providers": providers}))
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    captures = {name: {"requests": {}, "replies": {}, "events": {}} for name in ("modern", "legacy")}
    first, prior = captures["modern"], captures["legacy"]
    with FixtureHost(binary, home, env) as daemon, ExitStack() as sockets:
        listen = daemon.start()["listen"]
        token = (home / "runtime/local-credential").read_text().strip()
        client = uuid4().hex

        def connect(owned):
            return sockets.enter_context(EventWire(listen, token, client, owned=owned))

        a, b, legacy, editor = connect(True), connect(True), connect(False), connect(True)
        a_initial = a.subscribe(first, "accepted", events=[UPDATE], notifications=False)

        # Run this before the legacy checks so the original false success is isolated.
        def malformed(wire, shots):
            for label, fields in INVALID.items():
                result = wire.record(shots, label, SET, **fields)
                assert result["type"] == "rpc_error", f"Malformed subscription did not return rpc_error: {label}"
                assert result["payload"]["code"] == "unknown_schema"
                assert "subscriptionId" not in result["payload"]

        malformed(a, first)
        legacy.subscribe(prior, "accepted", events=[UPDATE])
        malformed(legacy, prior)
        b_shots = {"requests": {}, "replies": {}, "events": {}}
        b_initial = b.subscribe(b_shots, "accepted", events=[UPDATE])
        filtered = {label: a.subscribe(first, label, events=events) for label, events in FILTERED.items()}
        extra = a.subscribe(first, "duplicates", events=[UPDATE] * 64 + [CONFIG])
        notifications = a.subscribe(first, "notifications", events=[], notifications=True)
        assert len({a_initial, b_initial, extra, notifications, *filtered.values()}) == 4 + len(filtered)

        def edit(enabled):
            _, result = editor.correlated("set_daemon_config_request", config={
                "providers": {"codex": {"enabled": enabled}},
            })
            assert result["message"]["type"] == "set_daemon_config_response", "Fixture catalog edit failed"

        def release(wire, shots, label, owner):
            body = wire.record(shots, label, RELEASE, subscriptionId=owner)
            assert body["type"] == "subscription.release.response"
            assert body["payload"]["subscriptionId"] == owner

        release(a, first, "cross_release", b_initial)
        edit(False)
        expected = {(UPDATE, a_initial), (UPDATE, extra), (CONFIG, extra),
                    *((UPDATE, owner) for owner in filtered.values())}
        first_events = a.wait_events(len(expected))
        assert {categorize(frame) for frame in first_events} == expected, "Admission lost an earlier listener or a valid category after duplicates"
        first["events"]["catalog_update"] = next(frame for frame in first_events
                                                  if categorize(frame) == (UPDATE, a_initial))
        first["events"]["distinct_update"] = next(frame for frame in first_events
                                                   if categorize(frame) == (CONFIG, extra))
        for label, owner in filtered.items():
            first["events"][label + "_update"] = next(frame for frame in first_events
                                                       if categorize(frame) == (UPDATE, owner))
        assert [categorize(frame) for frame in b.wait_events(1)] == [(UPDATE, b_initial)], (
            "Cross-release removed a subscription on another physical socket"
        )
        legacy_update, = legacy.wait_events(1)
        assert categorize(legacy_update) == (UPDATE, None)
        prior["events"]["catalog_update"] = legacy_update

        # A mixed array is accepted, and its known category survives filtering
        # even on the older connection where acceptance replaces the listener.
        enabled = False
        for label, events in FILTERED.items():
            legacy.subscribe(prior, label, events=events)
            enabled = not enabled
            edit(enabled)
            assert {categorize(frame) for frame in a.wait_events(len(expected))} == expected
            assert [categorize(frame) for frame in b.wait_events(1)] == [(UPDATE, b_initial)]
            event, = legacy.wait_events(1)
            assert categorize(event) == (UPDATE, None)
            prior["events"][label + "_update"] = event

        legacy.subscribe(prior, "replacement", events=[CONFIG])
        release(a, first, "release", a_initial)
        edit(not enabled)
        remaining = expected - {(UPDATE, a_initial)}
        assert {categorize(frame) for frame in a.wait_events(len(remaining))} == remaining
        assert [categorize(frame) for frame in b.wait_events(1)] == [(UPDATE, b_initial)], (
            "Owner release stopped a peer on a different physical socket"
        )
        replacement, = legacy.wait_events(1)
        assert categorize(replacement) == (CONFIG, None)
        prior["events"]["replacement_update"] = replacement
        # Drain any delayed catalog result on the same connection.
        try:
            legacy.receive(UPDATE, timeout=.25)
        except TimeoutError:
            pass
        assert not legacy.events, "Legacy replacement retained its earlier listener"
        assert token not in json.dumps(captures), "Fixture capture leaked its credential"
    return captures


if __name__ == "__main__":
    assert len(sys.argv) in (2, 3), "Usage: event_subscription_journey.py PILSNER [CAPTURE_JSON]"
    with tempfile.TemporaryDirectory(prefix="pilsner-event-subscriptions-") as directory:
        frames = exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
    if len(sys.argv) == 3:
        with Path(sys.argv[2]).open("x", encoding="utf-8") as stream:
            json.dump(frames, stream)
    print("PASS: direct session event admission, category filtering, ownership and legacy replacement")
