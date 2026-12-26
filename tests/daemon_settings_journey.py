#!/usr/bin/env python3
"""Qualify owner-only settings, live delivery, and disk preservation on loopback."""

import argparse
from collections import deque
from contextlib import ExitStack
from copy import deepcopy
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile
import time
from uuid import uuid4

from daemon_password_journey import PasswordWire, ping
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

GET = "get_daemon_config_request"
SET = "set_daemon_config_request"
CHANGED = "daemon_config_changed"
EVENT = "status." + CHANGED
FLAGS = ("agentProfiles", "idleRuntimeCleanupSetting", "pilsnerDaemonSettings", "metadataGenerationInstructions", "usageSetting")
LAUNCH = "fixture-private-launch"
ENV = "fixture-private-env"
PROFILE = "fixture-private-profile"


class CaptureChanges:
    def __init__(self, *args):
        self.updates = deque()
        self.hello = None
        super().__init__(*args)

    def _read(self, deadline):
        frame = super()._read(deadline)
        payload = frame.get("message", {}).get("payload", {})
        if payload.get("status") == "server_info" and self.hello is None:
            self.hello = payload
        if payload.get("status") == CHANGED:
            self.updates.append(payload["config"])
        return frame


class RecordingOwner(CaptureChanges, Wire):
    pass


class RecordingVisitor(CaptureChanges, PasswordWire):
    pass


def exercise(binary, root, sdk):
    home = root / "home"
    home.mkdir(mode=0o700)
    config = home / "config.json"
    launch = root / LAUNCH
    launch_log = root / "provider-was-launched"
    launch.write_text("#!/bin/sh\n: > " + shlex.quote(str(launch_log)) + "\nexit 1\n")
    launch.chmod(0o700)
    password = "settings-fixture-" + uuid4().hex
    baseline_profile = {"id": "fixture-initial", "name": "Initial profile", "provider": "codex",
                        "notes": PROFILE + "-initial"}
    updated_profile = {"id": "fixture-updated", "name": "Updated profile", "provider": "codex",
                       "model": "fixture-model", "systemPrompt": PROFILE + "-prompt"}
    terminal_profile = {"id": "fixture-terminal", "name": "Fixture terminal", "command": "/bin/sh",
                        "args": ["-c", "exit 0", "fixture", "{{{prompt}}}"], "icon": "cursor"}
    baseline = {
        "listen": "127.0.0.1:0", "idleRuntimeCleanup": True,
        "agentProfiles": [baseline_profile], "trustedWorkspaces": [],
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("codex", "claude", "copilot", "omp", "opencode", "pi")},
    }
    baseline["providers"]["codex"].update(command=str(launch), env={"FIXTURE_SECRET": ENV},
                                         args=["--fixture-held-arg"])
    config.write_text(json.dumps(baseline))
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.environ.get("PATH", os.defpath),
           "LANG": "C.UTF-8", "PASEO_VOICE_MODE_ENABLED": "1",
           "PASEO_DICTATION_STT_PROVIDER": "openai"}
    secrets = [LAUNCH, ENV, "--fixture-held-arg", password]

    def safe(value, *, visitor=False):
        data = json.dumps(value, sort_keys=True)
        assert not any(secret in data for secret in secrets), "Settings wire exposed private values"
        if not visitor:
            data = data.replace(json.dumps([terminal_profile], sort_keys=True), "[]")
        assert not any('"' + key + '"' in data for key in ("command", "args", "env", "passwordVerifier",
                                                         "passwordFile", "envOverrides")), "Settings wire exposed private fields"
        if visitor:
            assert PROFILE not in data, "Password socket received private profile content"

    def owner(listen):
        token = (home / "runtime/local-credential").read_text().strip()
        peer = RecordingOwner(listen, token, str(uuid4()))
        safe(peer.server_info)
        assert all(peer.server_info.get("features", {}).get(flag) is True for flag in FLAGS)
        return peer

    def request(peer, kind, *, rejected=None, **fields):
        request_id = str(uuid4())
        peer.send(kind, requestId=request_id, **fields)
        reply = peer.receive("rpc_error" if rejected else kind.replace("request", "response"),
                             request_id, timeout=20)
        safe(reply, visitor=isinstance(peer, RecordingVisitor))
        if rejected:
            assert reply["requestType"] == kind
            assert isinstance(reply["error"], str) and reply["error"]
            assert reply["code"] == rejected, reply
        return reply

    def subscribe(peer):
        request_id = str(uuid4())
        kind = "session.events.set_subscription"
        peer.send(kind + ".request", requestId=request_id, events=[EVENT])
        frame = peer.receive(kind + ".response", request_id)
        safe(frame, visitor=isinstance(peer, RecordingVisitor))
        assert isinstance(frame["subscriptionId"], str) and frame["subscriptionId"]
        return frame["subscriptionId"]

    def release(peer, subscription):
        request_id = str(uuid4())
        kind = "subscription.release"
        peer.send(kind + ".request", requestId=request_id, subscriptionId=subscription)
        peer.receive(kind + ".response", request_id)

    def server_message(peer, predicate, timeout=10):
        deadline = time.monotonic() + timeout
        while True:
            frame = peer._read(deadline)
            safe(frame, visitor=isinstance(peer, RecordingVisitor))
            message = frame.get("message", {})
            if predicate(message):
                return message

    def changed(peer):
        if not peer.updates:
            server_message(peer, lambda msg: msg.get("type") == "status"
                           and msg["payload"].get("status") == CHANGED)
        update = peer.updates.popleft()
        safe(update, visitor=isinstance(peer, RecordingVisitor))
        return update

    def quiet(peer):
        # Check everything queued before pong, then give asynchronous delivery a bounded window.
        assert not peer.updates, "Unexpected settings event already received"
        request_id = str(uuid4())
        peer.send("ping", requestId=request_id)

        def barrier(message):
            assert message.get("payload", {}).get("status") != CHANGED, "Unexpected settings event"
            return message.get("type") == "pong" and message["payload"].get("requestId") == request_id

        server_message(peer, barrier)
        try:
            server_message(peer, barrier, timeout=0.25)
        except TimeoutError:
            return
        raise AssertionError("Duplicate pong")

    def visitor_read(peer):
        request_id = str(uuid4())
        peer.send(GET, requestId=request_id)
        message = server_message(peer, lambda msg: msg.get("payload", {}).get("requestId") == request_id)
        if message["type"] == "rpc_error":
            assert message["payload"]["requestType"] == GET
        else:
            assert message["type"] == "get_daemon_config_response"
            visible = message["payload"]["config"]
            assert not visible.get("agentProfiles"), "Password socket got profiles"
            assert not visible.get("terminalProfiles"), "Password socket got terminal profiles"
            assert not visible.get("providers"), "Password socket got provider settings"
            assert visible.get("metadataGeneration") == {"providers": []}, "Password socket got metadata preferences"

    def on_disk():
        return json.loads(config.read_text())

    def assert_preserved():
        data = on_disk()
        assert data.get("passwordVerifier") == verifier, "Settings edit changed authentication"
        for name in ("command", "env", "args", "probe"):
            assert data["providers"]["codex"][name] == baseline["providers"]["codex"][name]
        assert data["providers"]["claude"] == baseline["providers"]["claude"]
        assert config.stat().st_mode & 0o077 == 0
        assert not launch_log.exists(), "Settings edit or reload launched a provider"

    with FixtureHost(binary, home, env) as daemon:
        listen = daemon.start()["listen"]
        token = (home / "runtime/local-credential").read_text().strip()
        with Wire(listen, token, str(uuid4())) as setup:
            request(setup, "daemon.auth.password.set.request", password=password)
        verifier = on_disk()["passwordVerifier"]

        # Check the leaves as well as forbidden field names in case a reply renames a key.
        def verifier_strings(value):
            if isinstance(value, dict):
                return [leaf for item in value.values() for leaf in verifier_strings(item)]
            return [value] if isinstance(value, str) and len(value) > 16 else []

        secrets.extend([token, *verifier_strings(verifier)])

        with ExitStack() as stack:
            writer = stack.enter_context(owner(listen))
            observer = stack.enter_context(owner(listen))
            visitor = stack.enter_context(RecordingVisitor(listen, password))
            hello = visitor.hello
            assert hello is not None
            safe(hello, visitor=True)
            assert all(hello.get("features", {}).get(flag) is not True for flag in FLAGS)
            first = request(writer, GET)["config"]
            assert request(observer, GET)["config"] == first
            assert first["features"]["voiceMode"]["enabled"] is False
            assert first["features"]["dictation"]["stt"]["provider"] == "local"
            assert first["idleRuntimeCleanup"] is True
            assert first["agentProfiles"] == [baseline_profile]
            assert first["providers"]["codex"]["enabled"] is False
            subscribe(writer)
            watcher = subscribe(observer)
            subscribe(visitor)
            visitor_read(visitor)
            before = config.read_bytes()
            request(visitor, SET, rejected="forbidden", config={"idleRuntimeCleanup": False})
            request(visitor, SET, rejected="forbidden", config={"terminalProfiles": [terminal_profile]})
            request(visitor, SET, rejected="forbidden", config={"metadataGeneration": {"instructions": "denied"}})
            request(visitor, SET, rejected="forbidden", config={"usage": {"enabled": False}})
            for patch in (
                {"usage": {}},
                {"usage": {"enabled": "yes"}},
                {"usage": {"enabled": True, "command": "denied"}},
                {"metadataGeneration": {}},
                {"metadataGeneration": {"instructions": 7}},
                {"metadataGeneration": {"instructions": "x" * 32769}},
                {"metadataGeneration": {"providers": [{"provider": "codex", "command": "not-allowed"}]}},
                {"metadataGeneration": {"providers": [{"provider": "codex", "model": " "}]}, "idleRuntimeCleanup": False},
                {"unknownSettingsFixture": True},
                {"idleRuntimeCleanup": "false"},
                {"providers": {"fixture-nonexistent": {"enabled": True}}},
                {"providers": {"codex": {"command": str(launch)}}},
                {"providers": {"codex": {"env": {"FIXTURE_SECRET": ENV}}}},
                {"providers": {"codex": {"shownModels": [2]}}},
                {"providers": {"codex": {"additionalModels": [{"id": "missing-label"}]}}},
                {"agentProfiles": [updated_profile, updated_profile]},
                {"terminalProfiles": [terminal_profile, terminal_profile]},
                {"terminalProfiles": [{**terminal_profile, "env": {"PRIVATE": "fixture"}}]},
                {"idleRuntimeCleanup": False, "providers": {"codex": {"enabled": "false"}}},
            ):
                request(writer, SET, rejected="invalid_request", config=patch)
                assert config.read_bytes() == before, "Rejected edit changed disk"
            assert request(writer, GET)["config"] == first
            quiet(writer)
            quiet(observer)
            quiet(visitor)

            # Block a real manual usage probe and switch the host off from a second socket.
            usage_probe = root / "usage-blocked"
            usage_probe.write_text("#!/bin/sh\n: > usage-started\nexec /bin/sleep 15\n")
            usage_probe.chmod(0o700)
            usage_source = home / "data/usage-sources.json"
            usage_source.write_text(json.dumps({"version": 1, "accounts": [{
                "source": "antigravity", "key": "delayed", "manual": True,
                "cli": {"executable": str(usage_probe)},
            }]}))
            pending_usage = str(uuid4())
            observer.send("usage.list_reports.request", requestId=pending_usage,
                          reportIds=["antigravity:delayed"], forceRefresh=True)
            deadline = time.monotonic() + 5
            while not (home / "usage-started").is_file():
                assert time.monotonic() < deadline, "Manual usage request was not started"
                time.sleep(0.02)

            patch = {"idleRuntimeCleanup": False, "usage": {"enabled": False}, "agentProfiles": [updated_profile],
                     "metadataGeneration": {"providers": [{"provider": "codex", "model": "fixture-model"},
                                                          {"provider": "claude", "thinkingOptionId": "high"}]},
                     "providers": {"codex": {"enabled": True, "shownModels": ["fixture-model"],
                                            "additionalModels": [{"id": "fixture-model",
                                                                  "label": "Fixture model"}]}}}
            persisted = request(writer, SET, config=patch)["config"]
            assert persisted["idleRuntimeCleanup"] is False
            assert persisted["usage"] == {"enabled": False}
            stopped = server_message(observer, lambda msg: msg.get("payload", {}).get("requestId") == pending_usage,
                                     timeout=5)
            assert stopped["type"] == "usage.list_reports.response", "Old report delivered after disabling usage"
            assert stopped["payload"]["error"] == "Usage is off on this host."
            usage_source.unlink()
            assert persisted["agentProfiles"] == [updated_profile]
            assert persisted["metadataGeneration"] == patch["metadataGeneration"]
            for key, value in patch["providers"]["codex"].items():
                assert persisted["providers"]["codex"][key] == value
            assert changed(writer) == persisted
            assert changed(observer) == persisted
            assert request(observer, GET)["config"] == persisted
            persisted = request(writer, SET, config={"metadataGeneration": {"instructions": "  Brief titles.  "}})["config"]
            assert persisted["metadataGeneration"] == {**patch["metadataGeneration"], "instructions": "Brief titles."}
            assert changed(writer) == changed(observer) == persisted
            assert request(observer, "usage.list_reports.request")["error"] == "Usage is off on this host."
            request(observer, "provider.usage.list.request", rejected="provider_usage_list_failed")
            visitor_read(visitor)
            quiet(visitor)
            assert_preserved()

            # Touch each editable family through the file, then attempt the same live patch.
            unchanged = config.read_bytes()
            for family in ("idleRuntimeCleanup", "agentProfiles", "metadataGeneration", "usage", "providers"):
                external = deepcopy(on_disk())
                if family == "idleRuntimeCleanup":
                    external[family] = True
                elif family == "agentProfiles":
                    external[family] = [baseline_profile]
                elif family == "metadataGeneration":
                    external[family] = {"providers": []}
                elif family == "usage":
                    external[family] = {"enabled": True}
                else:
                    external[family]["codex"]["disabled"] = True
                config.write_text(json.dumps(external))
                held = config.read_bytes()
                request(writer, SET, rejected="config_conflict", config={"idleRuntimeCleanup": True})
                assert config.read_bytes() == held, "Live edit overwrote an external edit"
                assert request(writer, GET)["config"] == persisted, "External edit silently applied"
                config.write_bytes(unchanged)
            quiet(writer)
            quiet(observer)

            # A file edit to an unrelated field survives a partial settings patch.
            external = on_disk()
            external["trustedWorkspaces"] = ["fixture-disk-only-workspace"]
            config.write_text(json.dumps(external))
            release(observer, watcher)
            persisted = request(writer, SET, config={"idleRuntimeCleanup": True})["config"]
            assert persisted["idleRuntimeCleanup"] is True
            assert persisted["agentProfiles"] == [updated_profile]
            assert changed(writer) == persisted
            quiet(observer)
            quiet(visitor)
            assert on_disk()["trustedWorkspaces"] == external["trustedWorkspaces"]
            assert_preserved()

        if sdk:
            node = shutil.which("node")
            assert node, "Frozen SDK qualification requires Node"
            subprocess.run([node, Path(__file__).with_name("daemon_settings_codec.mjs"), *sdk, listen],
                           cwd=root, env=env | {"SETTINGS_FIXTURE_TOKEN": token,
                                                 "SETTINGS_FIXTURE_PRIVATE": json.dumps(secrets)},
                           timeout=180, check=True)
            with owner(listen) as current:
                persisted = request(current, GET)["config"]
                assert persisted["agentProfiles"][0]["id"] == "sdk-settings-main"
            assert_preserved()

        with owner(listen) as current, RecordingVisitor(listen, password) as visitor:
            subscribe(current)
            persisted = request(current, SET, config={"terminalProfiles": [terminal_profile]})["config"]
            assert persisted["terminalProfiles"] == [terminal_profile]
            assert changed(current) == persisted
            visitor_read(visitor)
            assert on_disk()["terminalProfiles"] == [terminal_profile]

        listen = daemon.restart()["listen"]
        with owner(listen) as current, RecordingVisitor(listen, password) as visitor:
            assert request(current, GET)["config"] == persisted
            assert persisted["metadataGeneration"]["instructions"] == "Brief titles."
            cleared = request(current, SET, config={"metadataGeneration": {"instructions": ""}})["config"]
            assert cleared["metadataGeneration"] == patch["metadataGeneration"]
            assert on_disk()["metadataGeneration"] == patch["metadataGeneration"]
            assert request(current, "usage.list_reports.request")["error"] == "Usage is off on this host."
            request(current, SET, config={"usage": {"enabled": True}})
            assert request(current, "usage.list_reports.request")["error"] is None
            visitor_read(visitor)
            ping(visitor)
        assert_preserved()
    print("PASS: owner settings, scoped changes and release, atomic rejection, disk preservation and restart")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="daemon-settings-") as folder:
        exercise(args.binary.resolve(strict=True), Path(folder).resolve(),
                 [path.resolve(strict=True) for path in args.sdk] if args.sdk else None)
