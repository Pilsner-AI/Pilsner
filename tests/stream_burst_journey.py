#!/usr/bin/env python3
"""Check burst delivery and exact persisted provider rows across a cold resume."""
import argparse
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


THREAD = "stream-burst-fixture"
BURSTS = 4
GROUPS = 32
DELTA_ROWS = BURSTS * GROUPS * 3


def notification(method, number, **params):
    return {"jsonrpc": "2.0", "method": method,
            "params": {"threadId": THREAD, "turnId": f"turn-{number}", **params}}


def provider_frames(number):
    yield notification("turn/started", number, turn={"id": f"turn-{number}"})
    for burst in range(BURSTS):
        for group in range(GROUPS):
            tag = f"{number}:{burst}:{group}"
            yield notification("item/reasoning/summaryTextDelta", number,
                               itemId=f"thought-{burst}", delta=f"think {tag}\n")
            yield notification("item/agentMessage/delta", number,
                               itemId=f"reply-{burst}", delta=f"reply {tag} ")
            yield notification("item/agentMessage/delta", number,
                               itemId=f"reply-{burst}", delta=f"{tag}\u2022")
        yield notification("item/completed", number,
                           item={"id": f"thought-{burst}", "type": "reasoning",
                                 "summary": [f"boundary {number}:{burst}"], "content": []})
    yield notification("turn/completed", number, turn={"id": f"turn-{number}", "status": "completed"})


def provider(root):
    session_method = None
    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        params = request.get("params", {})
        if method == "initialized":
            continue
        if method == "initialize":
            result = {"userAgent": "codex/0.159.0"}
        elif method in ("thread/start", "thread/resume"):
            assert session_method is None
            session_method = method
            if method == "thread/resume":
                assert params["threadId"] == THREAD
            result = {"thread": {"id": THREAD}}
        elif method == "turn/start":
            assert params["threadId"] == THREAD
            inputs = params["input"]
            assert len(inputs) == 1 and inputs[0]["type"] == "text"
            number = int(inputs[0]["text"].removeprefix("burst "))
            assert number in (1, 2)
            assert session_method == ("thread/start" if number == 1 else "thread/resume")
            with (root / "turns.jsonl").open("a") as ledger:
                ledger.write(json.dumps([number, session_method, os.getpid()]) + "\n")
            result = {"turn": {"id": f"turn-{number}"}}
        else:
            raise AssertionError(method)
        print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)
        if method == "turn/start":
            sys.stdout.write("".join(json.dumps(frame) + "\n" for frame in provider_frames(number)))
            sys.stdout.flush()


def expected(number, message):
    yield "user_message", {"text": f"burst {number}", "clientMessageId": message, "turnId": message}
    yield "turn_started", {"turnId": message}
    yield "session_started", {"type": "session_started", "session_id": THREAD, "turnId": message}
    for frame in provider_frames(number):
        method = frame["method"]
        if method in ("item/agentMessage/delta", "item/reasoning/summaryTextDelta"):
            kind = "text_delta" if method == "item/agentMessage/delta" else "reasoning_delta"
            yield kind, {"type": kind, "text": frame["params"]["delta"], "turnId": message}
        elif method == "turn/completed":
            # The provider terminal frame is normalized into the durable
            # `completed` row below; it is not emitted as a second native row.
            continue
        else:
            yield "native", {"type": "native", "kind": method, "payload": frame, "turnId": message}
    yield "completed", {"type": "completed", "turnId": message}


def rpc(wire, action, args, key):
    wire.send("pilsner.request", action=action, args=args, requestId=key, idempotencyKey=key)
    return wire.receive("pilsner.response", key, timeout=15)["result"]


def run_turn(endpoint, credential, agent, number):
    with (Wire(endpoint["listen"], credential, f"burst-watch-{number}") as watch,
          Wire(endpoint["listen"], credential, f"burst-send-{number}") as send):
        assert rpc(watch, "watch", {"id": agent}, "watch") == {"subscribed": True}
        receipt = rpc(send, "agent.send.scoped",
                      {"args": {"id": agent, "prompt": f"burst {number}", "activeTurnBehavior": "queue"}},
                      f"burst-{number}")
        assert receipt["accepted"] and receipt["agentId"] == agent, receipt
        live = []
        for _ in range(DELTA_ROWS + BURSTS + 16):
            row = watch.receive("pilsner.event", timeout=15)
            if row.get("agentId") != agent or "seq" not in row:
                continue
            live.append((row["seq"], row["kind"], row["data"], row["at"]))
            if row["kind"] == "completed":
                break
        assert live and live[-1][1] == "completed", live[-3:]
        send.send("wait_for_finish_request", requestId="settled", agentId=agent,
                  pilsnerMessageId=receipt["messageId"], timeoutMs=15000)
        result = send.receive("wait_for_finish_response", "settled", timeout=16)
        assert result["status"] == "idle" and result["final"] == {"id": agent}, result
        return live, receipt["messageId"]


def read_rows(home, agent, messages):
    uri = (home / "data/pilsner.db").as_uri() + "?mode=ro"
    with closing(sqlite3.connect(uri, uri=True)) as db:
        assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
        assert db.execute("SELECT status, session_id FROM agents WHERE id=?", (agent,)).fetchone() == (
            "idle", THREAD)
        assert dict(db.execute("SELECT message_id,state FROM send_outcomes WHERE agent_id=?", (agent,))) == {
            message: "completed" for message in messages}
        return [(seq, kind, json.loads(data), at) for seq, kind, data, at in db.execute(
            "SELECT seq,kind,data,at FROM timeline WHERE agent_id=? ORDER BY seq", (agent,))]


def verify(rows, first_seq, number, message):
    wanted = list(expected(number, message))
    assert len(rows) == len(wanted), (len(rows), len(wanted), rows[:3], rows[-3:])
    for index, ((seq, kind, data, _), (expected_kind, expected_data)) in enumerate(zip(rows, wanted)):
        assert (seq, kind, data) == (first_seq + index, expected_kind, expected_data), (
            seq, kind, data, first_seq + index, expected_kind, expected_data)


def exercise(binary, root, diagnostics):
    home, project = root / "home", root / "project"
    home.mkdir(mode=0o700)
    project.mkdir()
    config = {
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {"command": sys.executable, "probe": False,
                      "args": ["-B", str(Path(__file__).resolve()), "--provider", str(root)]},
        },
    }
    (home / "config.json").write_text(json.dumps(config))
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
    if diagnostics:
        env["PILSNER_CHECKPOINT_DIAGNOSTICS"] = "1"
    with FixtureHost(binary, home, env) as daemon:
        first_endpoint = daemon.start()
        credential = (home / "runtime/local-credential").read_text()
        with Wire(first_endpoint["listen"], credential, "burst-setup") as wire:
            workspace = rpc(wire, "workspace.create", {"cwd": str(project)}, "workspace")["id"]
            agent = rpc(wire, "agent.create", {"workspaceId": workspace, "provider": "codex"}, "agent")["id"]
        first, first_message = run_turn(first_endpoint, credential, agent, 1)
        verify(first, 1, 1, first_message)
        daemon.stop()
        assert read_rows(home, agent, [first_message]) == first
        second_endpoint = daemon.start()
        credential = (home / "runtime/local-credential").read_text()
        assert second_endpoint["serverId"] == first_endpoint["serverId"]
        assert read_rows(home, agent, [first_message]) == first
        second, second_message = run_turn(second_endpoint, credential, agent, 2)
        verify(second, len(first) + 1, 2, second_message)
        daemon.stop()
        assert read_rows(home, agent, [first_message, second_message]) == first + second
        turns = [json.loads(line) for line in (root / "turns.jsonl").read_text().splitlines()]
        assert [(n, method) for n, method, _ in turns] == [(1, "thread/start"), (2, "thread/resume")]
        assert turns[0][2] != turns[1][2]
        if diagnostics:
            summaries = [json.loads(line) for line in daemon.log.read_text().splitlines()
                         if line.startswith('{"') and '"event":"sqlite_checkpoint_diagnostics"' in line]
            assert len(summaries) == 2, summaries
            print("SQLite writer jobs per daemon epoch:",
                  [summary["metrics"]["writerWork"]["count"] for summary in summaries])
    print(f"PASS: {2 * DELTA_ROWS} exact deltas, native boundaries, live order and cold Codex resume")


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--provider":
        assert sys.argv[3] == "app-server"
        provider(Path(sys.argv[2]))
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("binary", type=Path)
        parser.add_argument("--checkpoint-diagnostics", action="store_true")
        args = parser.parse_args()
        with tempfile.TemporaryDirectory(prefix="pilsner-stream-burst-") as temp:
            exercise(args.binary.resolve(strict=True), Path(temp).resolve(), args.checkpoint_diagnostics)
