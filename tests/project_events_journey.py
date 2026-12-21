#!/usr/bin/env python3
"""Exercise implicit and explicit project events across physical sockets."""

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


VIEWS = {
    "implicit": {"project_updates": True},
    "explicit_legacy": {"project_updates": True, "explicit_event_subscriptions": True},
    "direct_legacy": {"explicit_event_subscriptions": True},
    "owned": {"project_updates": True, "owned_subscriptions": True},
    "combined_legacy": {"project_updates": True},
    "silent": {},
}
SET = "session.events.set_subscription.request"
RELEASE = "subscription.release.request"
PROJECT = "project.update"


class ProjectWire(Wire):
    def __init__(self, listen, token, client, capabilities):
        self.capabilities = capabilities
        self.shots = {"requests": {}, "replies": {}, "events": {}}
        super().__init__(listen, token, client)

    def _send_json(self, frame):
        if frame["type"] == "hello":
            frame = {**frame, "capabilities": self.capabilities}
            self.shots["requests"]["hello"] = {key: value for key, value in frame.items() if key != "auth"}
        super()._send_json(frame)

    def call(self, case, kind, reply, **fields):
        body = {"type": kind, "requestId": uuid4().hex, **fields}
        sent = {"type": "session", "message": body}
        self._send_json(sent)
        deadline = time.monotonic() + 15
        while True:
            frame = self._read(deadline)
            message = frame.get("message", {})
            payload = message.get("payload", {})
            if payload.get("requestId") == body["requestId"]:
                assert message["type"] == reply, "Unexpected correlated fixture reply"
                if case:
                    self.shots["requests"][case] = sent
                    self.shots["replies"][case] = frame
                return payload

    def subscribe(self):
        response = self.call("subscribe", SET, SET.replace("request", "response"), events=[PROJECT])
        assert isinstance(response.get("subscriptionId"), str) and response["subscriptionId"]
        return response["subscriptionId"]

    def through_workspace(self, marker, target, kind):
        frames = []
        deadline = time.monotonic() + 15
        while True:
            frame = self._read(deadline)
            message = frame.get("message", {})
            payload = message.get("payload", {})
            if message.get("type") == "workspace_update" and payload.get("workspace", {}).get("id") == marker:
                return frames
            if message.get("type") == PROJECT:
                ident = payload["projectId"] if payload["kind"] == "remove" else payload["project"]["projectId"]
                if ident == target:
                    assert payload["kind"] == kind
                    frames.append(frame)


def exercise(binary, root):
    home = root / "home"
    home.mkdir(mode=0o700)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }))
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    def create(action, cwd, **fields):
        proc = subprocess.run(
            [binary, "--home", home, "--json", "rpc", action, json.dumps({"cwd": str(cwd), **fields})],
            env=env, capture_output=True, text=True, timeout=20,
        )
        assert proc.returncode == 0, "Fixture project or workspace creation failed"
        return json.loads(proc.stdout)["id"]

    marker_dir = root / "markers"
    marker_dir.mkdir()
    with FixtureHost(binary, home, env) as host, ExitStack() as sockets:
        endpoint = host.start()
        token = (home / "runtime/local-credential").read_text().strip()
        client_id = uuid4().hex
        marker_project = create("project.create", marker_dir)
        peers = {name: sockets.enter_context(ProjectWire(endpoint["listen"], token, client_id, caps))
                 for name, caps in VIEWS.items()}
        editor = sockets.enter_context(ProjectWire(endpoint["listen"], token, client_id, {}))
        for peer in peers.values():
            peer.call(None, "fetch_workspaces_request", "fetch_workspaces_response", subscribe={})

        def one_pass(label, recipients, *, record=False):
            cwd = root / label
            cwd.mkdir()
            project = create("project.create", cwd)
            upsert_seqs = {}
            for kind in ("upsert", "remove"):
                if kind == "remove":
                    removed = editor.call(None, "project.remove.request", "project.remove.response", projectId=project)
                    assert removed["accepted"] is True, "Fixture project removal was not accepted"
                # The marker follows the project operation in the broadcast queue
                # and gets delivered to every peer through its workspace listener.
                marker = create("workspace.create", marker_dir, projectId=marker_project, name=label + "-" + kind)
                for name, peer in peers.items():
                    matches = peer.through_workspace(marker, project, kind)
                    expected = name in recipients
                    assert len(matches) == int(expected), f"{name} got {len(matches)} {kind} events; expected {int(expected)}"
                    if expected:
                        frame, = matches
                        body = frame["message"]["payload"]
                        owner = recipients[name]
                        if owner is not None:
                            assert body.get("subscriptionId") == owner
                        else:
                            assert "subscriptionId" not in body
                        assert isinstance(body["generation"], str) and body["generation"]
                        assert type(body["seq"]) is int
                        if kind == "upsert":
                            upsert_seqs[name] = body["generation"], body["seq"]
                        else:
                            generation, sequence = upsert_seqs[name]
                            assert body["generation"] == generation and body["seq"] > sequence
                        if record:
                            peer.shots["events"][kind] = frame

        implicit = {"implicit": None, "combined_legacy": None}
        one_pass("before-subscription", implicit)
        registrations = {}
        for name in ("explicit_legacy", "direct_legacy", "owned", "combined_legacy"):
            registrations[name] = peers[name].subscribe()
        assert len(set(registrations.values())) == 4
        enrolled = {**implicit, "explicit_legacy": None, "direct_legacy": None, "owned": registrations["owned"]}
        one_pass("all-active", enrolled, record=True)

        foreign = peers["implicit"].call("cross_release", RELEASE, RELEASE.replace("request", "response"),
                                         subscriptionId=registrations["owned"])
        assert foreign["subscriptionId"] == registrations["owned"]
        one_pass("after-cross-release", enrolled)
        removed = peers["owned"].call("release", RELEASE, RELEASE.replace("request", "response"),
                                     subscriptionId=registrations["owned"])
        assert removed["subscriptionId"] == registrations["owned"]
        one_pass("after-owner-release", {name: owner for name, owner in enrolled.items() if name != "owned"})
        capture = {name: peer.shots for name, peer in peers.items()}
        assert token not in json.dumps(capture)
        return capture


if __name__ == "__main__":
    assert len(sys.argv) in (2, 3), "Usage: project_events_journey.py PILSNER [CAPTURE_JSON]"
    with tempfile.TemporaryDirectory(prefix="pilsner-project-events-") as directory:
        frames = exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
    if len(sys.argv) == 3:
        with Path(sys.argv[2]).open("x", encoding="utf-8") as stream:
            json.dump(frames, stream)
    print("PASS: direct project updates, capability gating, tagged ownership, and release")
