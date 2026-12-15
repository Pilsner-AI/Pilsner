import json
import os
import sys

assert sys.argv[-1] == "app-server"
mode = os.environ["CODEX_REWIND_FIXTURE_MODE"]
source = "fixture-original"
fork_id = "fixture-fork"
turns = [{"id": f"turn-{i}", "status": "completed"} for i in range(1, 4)]
threads = {source: turns}

with open(os.environ["CODEX_REWIND_FIXTURE_LOG"], "a", encoding="utf-8") as journal:
    for line in sys.stdin:
        frame = json.loads(line)
        method = frame["method"]
        p = frame.get("params", {})
        journal.write(json.dumps(frame) + "\n")
        journal.flush()
        if method == "initialized":
            continue
        if method == "initialize":
            reply = {"userAgent": "fixture/0.156.0" if mode in ("new", "paginated") else "fixture/0.155.0"}
        elif method == "thread/read":
            tid = p["threadId"]
            thread = {
                "id": tid,
                "historyMode": "paginated" if mode == "paginated" else "legacy",
                "status": {"type": "active" if mode == "active" else "idle"},
            }
            if tid == fork_id:
                thread["forkedFromId"] = source
            if p["includeTurns"]:
                thread["turns"] = threads[tid]
            reply = {"thread": thread}
        elif method == "thread/turns/list":
            assert p["sortDirection"] == "asc" and p["itemsView"] == "notLoaded"
            offset = int(p.get("cursor", "0"))
            items = threads[p["threadId"]]
            reply = {"data": items[offset : offset + 1], "nextCursor": str(offset + 1) if offset + 1 < len(items) else None}
        elif method == "config/read":
            assert mode in ("custom", "custom-config-error")
            assert p == {"cwd": os.getcwd()}
            if mode == "custom-config-error":
                print(json.dumps({"id": frame["id"], "error": {"code": -32601, "message": "private config detail"}}), flush=True)
                continue
            reply = {"config": {"developer_instructions": "configured"}}
        elif method == "thread/fork":
            if mode == "custom":
                assert p["developerInstructions"] == "configured\n\nadditional"
            else:
                assert "developerInstructions" not in p
            assert p["threadId"] == source
            assert p["excludeTurns"] and p["persistExtendedHistory"]
            if mode == "reject":
                print(json.dumps({"id": frame["id"], "error": {"code": -32601, "message": "method unavailable"}}), flush=True)
                continue
            if mode == "disconnect":
                sys.exit(0)
            if mode in ("new", "paginated"):
                cut = next(i for i, turn in enumerate(turns) if turn["id"] == p["beforeTurnId"])
                threads[fork_id] = turns[:cut]
            else:
                assert "beforeTurnId" not in p
                threads[fork_id] = list(turns)
            reply = {"thread": {"id": fork_id, "forkedFromId": "other-thread" if mode == "wrong-parent" else source}}
        elif method == "thread/rollback":
            assert p["threadId"] == fork_id
            assert p["numTurns"] > 0
            threads[fork_id] = threads[fork_id][: -p["numTurns"]]
            if mode == "wrong-prefix":
                threads[fork_id][0] = {"id": "wrong-retained-turn", "status": "completed"}
            reply = {"thread": {"id": fork_id}}
        else:
            raise AssertionError(f"Unexpected request: {method}")
        print(json.dumps({"id": frame["id"], "result": reply}), flush=True)
