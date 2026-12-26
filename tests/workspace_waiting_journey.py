#!/usr/bin/env python3
"""Check workspace waiting compatibility on two direct sockets with one client ID."""

from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


class WorkspaceWire(Wire):
    capture_outbound = {"fetch_workspace_response", "fetch_workspaces_response", "workspace_update"}

    def __init__(self, listen, token, client_id, *, waiting):
        self.capabilities = {"owned_subscriptions": True}
        if waiting:
            self.capabilities["workspace_waiting_status"] = True
        super().__init__(listen, token, client_id, capture=[])

    def _send_json(self, frame):
        if frame["type"] == "hello":
            frame = {**frame, "capabilities": self.capabilities}
        super()._send_json(frame)

    def call(self, kind, reply, **fields):
        request_id = uuid4().hex
        self.send(kind, requestId=request_id, **fields)
        return self.receive(reply, request_id, timeout=15)

    def exact(self, workspace):
        return self.call("fetch_workspace_request", "fetch_workspace_response", workspaceId=workspace)["workspace"]

    def list(self, **fields):
        return self.call("fetch_workspaces_request", "fetch_workspaces_response", **fields)

    def pages(self):
        rows = {}
        cursors = set()
        page = {"limit": 1}
        for _ in range(8):
            result = self.list(page=page)
            assert len(result["entries"]) <= 1
            for row in result["entries"]:
                assert row["id"] not in rows, "Workspace repeated across pages"
                rows[row["id"]] = row["status"]
            cursor = result["pageInfo"].get("nextCursor")
            if not cursor:
                return rows
            assert cursor not in cursors
            cursors.add(cursor)
            page = {"limit": 1, "cursor": cursor}
        raise AssertionError("Workspace paging did not terminate")

    def update(self, workspace, subscription, generation, after, expected):
        for _ in range(12):
            body = self.receive("workspace_update", timeout=15)
            assert body["subscriptionId"] == subscription, "Workspace update used another socket's subscription"
            assert body["generation"] == generation and body["seq"] > after
            if body["kind"] == "upsert" and body["workspace"]["id"] == workspace:
                assert body["workspace"]["status"] == expected, "Workspace live update had the wrong status"
                return body["seq"]
        raise AssertionError("Workspace upsert not delivered")


def statuses(reply):
    return {entry["id"]: entry["status"] for entry in reply["entries"]}


def exercise(binary, root):
    home = root / "home"
    home.mkdir(mode=0o700)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": "/bin/false", "probe": False},
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
        },
    }))
    env = {
        "HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2",
    }

    def cli(*args):
        result = subprocess.run(
            [binary, "--home", home, "--json", *args], env=env, stdin=subprocess.DEVNULL,
            capture_output=True, text=True, timeout=20,
        )
        assert result.returncode == 0, f"Synthetic fixture CLI {args[0]} failed"
        return json.loads(result.stdout)

    def rpc(method, **args):
        return cli("rpc", method, json.dumps(args))

    def workspace(name):
        path = root / name
        path.mkdir()
        return cli("workspace", "create", path, "--name", name)["id"]

    with FixtureHost(binary, home, env) as host:
        server = host.start()["serverId"]
        gated, failed, stable = (workspace(name) for name in ("Waiting fixture", "Failed fixture", "Idle fixture"))
        queued = rpc("agent.create", workspaceId=gated, provider="codex")["id"]
        errored = rpc("agent.create", workspaceId=failed, provider="codex")["id"]
        host.stop()
        # A permission gate produces needs_input. Seed the persisted waiting state
        # while stopped so each socket reads the same durable underlying row.
        with closing(sqlite3.connect(home / "data/pilsner.db")) as db, db:
            assert db.execute("UPDATE agents SET status='waiting' WHERE id=?", (queued,)).rowcount == 1
            assert db.execute(
                "UPDATE agents SET status='error',attention_reason='error',attention_at=updated WHERE id=?", (errored,),
            ).rowcount == 1
        endpoint = host.start()
        assert endpoint["serverId"] == server

        credential = (home / "runtime/local-credential").read_text().strip()
        client_id = uuid4().hex
        with WorkspaceWire(endpoint["listen"], credential, client_id, waiting=False) as legacy, \
             WorkspaceWire(endpoint["listen"], credential, client_id, waiting=True) as modern:
            common = {failed: "failed", stable: "done"}
            views = ((modern, "waiting"), (legacy, "running"))
            snapshots = {}
            initial = modern.exact(stable)
            assert initial["createdAt"] == initial["updatedAt"] == initial["statusEnteredAt"]
            assert initial["createdAt"] and initial["lastUserMessageAt"] is None
            waiting_since = modern.exact(gated)["statusEnteredAt"]
            assert waiting_since and legacy.exact(gated)["statusEnteredAt"] == waiting_since
            for wire, wanted in views:
                expected = {**common, gated: wanted}
                actual = wire.exact(gated)["status"]
                assert actual == wanted, f"Exact workspace status: expected {wanted}, got {actual}"
                assert wire.exact(failed)["status"] == "failed"
                assert wire.pages() == expected, "Directory page changed an unexpected workspace status"
                snapshot = wire.list(sync={}, subscribe={})
                assert statuses(snapshot) == expected, "Directory sync changed an unexpected workspace status"
                assert snapshot["sync"]["mode"] == "snapshot"
                snapshots[wire] = snapshot

            old_sub, new_sub = (snapshots[wire]["subscriptionId"] for wire in (legacy, modern))
            assert old_sub != new_sub, "Same client ID reused a subscription"
            legacy.call("subscription.release.request", "subscription.release.response", subscriptionId=new_sub)
            rpc("workspace.update", workspaceId=gated, title="Waiting fixture renamed")
            heads = {}
            for wire, wanted in views:
                snapshot = snapshots[wire]
                sync = snapshot["sync"]
                heads[wire] = wire.update(gated, snapshot["subscriptionId"], sync["generation"],
                                          sync["headSeq"], wanted)
                changes = wire.list(sync={"generation": sync["generation"], "afterSeq": sync["headSeq"]})
                assert changes["sync"]["mode"] == "changes" and statuses(changes) == {gated: wanted}
                renamed = wire.exact(gated)
                assert renamed["statusEnteredAt"] == waiting_since
                assert renamed["lastUserMessageAt"] is None
                assert renamed["updatedAt"] > waiting_since

            assert rpc("agent.archive", id=queued)["archived"] is True
            for wire, _ in views:
                snapshot = snapshots[wire]
                generation = snapshot["sync"]["generation"]
                head = wire.update(gated, snapshot["subscriptionId"], generation, heads[wire], "done")
                changes = wire.list(sync={"generation": generation, "afterSeq": heads[wire]})
                assert changes["sync"]["mode"] == "changes"
                assert changes["sync"]["headSeq"] >= head and statuses(changes) == {gated: "done"}
                finished = wire.exact(gated)
                assert finished["status"] == "done" and finished["statusEnteredAt"] > waiting_since
                assert finished["statusEnteredAt"] == changes["entries"][0]["statusEnteredAt"]
                assert wire.pages() == {**common, gated: "done"}

            legacy.call("subscription.release.request", "subscription.release.response", subscriptionId=old_sub)
            modern.call("subscription.release.request", "subscription.release.response", subscriptionId=new_sub)
            frames = {name: [frame for _, frame in wire.capture]
                      for name, wire in (("legacy", legacy), ("modern", modern))}
            assert credential not in json.dumps(frames), "Fixture capture exposed the local credential"
            return frames


if __name__ == "__main__":
    assert len(sys.argv) in (2, 3), "Usage: workspace_waiting_journey.py PILSNER [CAPTURE_JSON]"
    with tempfile.TemporaryDirectory(prefix="pilsner-workspace-waiting-") as directory:
        capture = exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
    if len(sys.argv) == 3:
        with Path(sys.argv[2]).open("x", encoding="utf-8") as stream:
            json.dump(capture, stream)
    print("PASS: legacy and modern workspace waiting fetch, pages, sync, upserts and transition")
