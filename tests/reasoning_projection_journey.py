#!/usr/bin/env python3
"""Compare reasoning row projection on two physical WebSockets with one client ID."""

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

REPLY = "fetch_agent_timeline_response"
ROWS = (
    (1, "user_message", "Start fixture"),
    (2, "reasoning_delta", "First"),
    (3, "reasoning_delta", " thought"),
    (5, "reasoning_delta", "After a gap"),
    (6, "user_message", "Second prompt"),
    (7, "reasoning_delta", "After the user"),
    (8, "text_delta", "Assistant"),
    (9, "text_delta", " reply"),
)


def timestamp(seq):
    return f"2026-01-02T03:04:{seq:02d}.000Z"


class Peer(Wire):
    capture_outbound = {REPLY}

    def __init__(self, listen, token, client, modern):
        self.modern = modern
        self.shots = {}
        super().__init__(listen, token, client, capture=[])

    def _send_json(self, frame):
        if frame["type"] == "hello" and self.modern:
            frame = {**frame, "capabilities": {"reasoning_merge_enum": True}}
        super()._send_json(frame)

    def timeline(self, agent, label, projection="projected", **fields):
        request = uuid4().hex
        self.send("fetch_agent_timeline_request", requestId=request, agentId=agent,
                  projection=projection, **fields)
        page = self.receive(REPLY, request, timeout=10)
        assert page["error"] is None and not page["reset"]
        assert page["agentId"] == agent and page["projection"] == projection
        self.shots[label] = self.capture[-1][1]
        return page["entries"], page["epoch"]


def check(rows, expected):
    assert [(row["seqStart"], row["seqEnd"], row["item"]["type"], row["item"]["text"])
            for row in rows] == [(start, end, kind, text) for start, end, kind, text, _ in expected]
    for row, (start, end, _, _, marker) in zip(rows, expected, strict=True):
        assert row["timestamp"] == timestamp(end), "Projection did not preserve the final timestamp"
        assert row["sourceSeqRanges"] == [{"startSeq": start, "endSeq": end}]
        expected_markers = [marker] if marker else []
        assert row["collapsed"] == expected_markers, (
            f"Merge markers for sequence {start}: expected {expected_markers}, got {row['collapsed']}"
        )


def exercise(binary, root):
    home, project = root / "home", root / "project"
    home.mkdir(mode=0o700)
    project.mkdir()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": "/bin/false", "probe": False},
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
        },
    }))
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    def cli(*args):
        result = subprocess.run(
            [binary, "--home", home, "--json", *args], env=env, stdin=subprocess.DEVNULL,
            capture_output=True, text=True, timeout=25,
        )
        assert result.returncode == 0, "Synthetic setup command failed"
        return json.loads(result.stdout)

    with FixtureHost(binary, home, env) as daemon:
        server = daemon.start()["serverId"]
        workspace = cli("workspace", "create", project)["id"]
        agent = cli("rpc", "agent.create", json.dumps({"workspaceId": workspace, "provider": "codex"}))["id"]
        daemon.stop()
        with closing(sqlite3.connect(home / "data/pilsner.db")) as db, db:
            db.executemany("INSERT INTO timeline (agent_id,seq,kind,data,at) VALUES (?,?,?,?,?)",
                           [(agent, seq, kind, json.dumps({"text": text}), timestamp(seq))
                            for seq, kind, text in ROWS])
        endpoint = daemon.start()
        assert endpoint["serverId"] == server
        token = (home / "runtime/local-credential").read_text().strip()
        cid = uuid4().hex
        with Peer(endpoint["listen"], token, cid, True) as modern, \
             Peer(endpoint["listen"], token, cid, False) as legacy:
            names = {"reasoning_delta": "reasoning", "text_delta": "assistant_message"}
            canonical = [(seq, seq, names.get(kind, kind), text, None) for seq, kind, text in ROWS]
            projected = [
                canonical[0], (2, 3, "reasoning", "First thought", "reasoning_merge"),
                *canonical[3:6], (8, 9, "assistant_message", "Assistant reply", "assistant_merge"),
            ]
            for peer in (modern, legacy):
                actual, epoch = peer.timeline(agent, "canonical", projection="canonical")
                check(actual, canonical)
                mode = lambda rows: [
                    (a, b, kind, text, None if mark == "reasoning_merge" and not peer.modern else mark)
                    for a, b, kind, text, mark in rows
                ]
                actual, projected_epoch = peer.timeline(agent, "projected")
                assert projected_epoch == epoch
                check(actual, mode(projected))
                spoof, _ = peer.timeline(agent, "spoof", reasoning_merge_enum=not peer.modern,
                                         capabilities={"reasoning_merge_enum": not peer.modern})
                assert spoof == actual, "A timeline payload overrode the negotiated capability"

                after = {"epoch": epoch, "seq": 2}
                before = {"epoch": epoch, "seq": 6}
                peer.shots.update(after_cursor=after, before_cursor=before)
                after_rows, _ = peer.timeline(agent, "after", direction="after", cursor=after, limit=6)
                check(after_rows, mode([*canonical[2:6], projected[-1]]))
                before_rows, _ = peer.timeline(agent, "before", direction="before", cursor=before, limit=4)
                check(before_rows, mode(projected[:3]))

            modern_rows = modern.shots["projected"]["message"]["payload"]["entries"]
            legacy_rows = legacy.shots["projected"]["message"]["payload"]["entries"]
            assert legacy_rows == [
                {**row, "collapsed": [mark for mark in row["collapsed"] if mark != "reasoning_merge"]}
                for row in modern_rows
            ], "Legacy adaptation changed more than the unsupported enum marker"
            shots = {"modern": modern.shots, "legacy": legacy.shots}
            assert token not in json.dumps(shots)
            return shots


if __name__ == "__main__":
    assert len(sys.argv) in (2, 3), "Usage: reasoning_projection_journey.py PILSNER [CAPTURE_JSON]"
    with tempfile.TemporaryDirectory(prefix="pilsner-reasoning-projection-") as directory:
        captured = exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
    if len(sys.argv) == 3:
        with Path(sys.argv[2]).open("x", encoding="utf-8") as output:
            json.dump(captured, output)
    print("PASS: socket-local reasoning marker, canonical rows, and projected page boundaries")
