import json
import os
import sys

assert sys.argv[-1] == "app-server"
mode = os.environ["CODEX_REWIND_FIXTURE_MODE"]
source = "fixture-original"
fork_id = "fixture-fork"
turns = [{"id": f"turn-{i}", "status": "completed"} for i in range(1, 4)]
threads = {source: turns}
history_mode = mode.startswith("history-")
paged_history = mode in ("history-pages", "history-cursor", "history-missing-item",
                         "history-open-item", "history-undated-item", "history-summary-pages",
                         "history-split-summary", "history-summary-items-paged")
if history_mode:
    turns = [
        {
            "id": f"turn-{i}",
            "status": "completed",
            "items": [
                {"id": f"user-{i}", "type": "userMessage", "content": [{"type": "text", "text": f" Prompt {i}\n"}]},
                {"id": f"reply-{i}", "type": "agentMessage", "text": f"Reply {i}\r\n"},
            ],
        }
        for i in range(1, 3)
    ]
    threads[source] = turns
    if mode == "history-incomplete":
        turns[1]["status"] = "inProgress"
    if mode == "history-tool":
        turns[1]["items"][1]["type"] = "commandExecution"
    if mode == "history-commentary-only":
        turns[1]["items"][1]["phase"] = "commentary"
    if mode in ("history-summary-legacy", "history-summary-pages", "history-raw-reasoning",
                "history-summary-order", "history-summary-duplicate-id", "history-split-summary",
                "history-summary-commentary", "history-summary-count", "history-summary-size",
                "history-summary-empty", "history-summary-wrong-type",
                "history-summary-items-legacy", "history-summary-items-paged"):
        summary = {"type": "reasoning", "id": "summary-2", "summary": [" First part.\n", "Second part. "], "content": []}
        if mode == "history-summary-count":
            summary["summary"] = ["part"] * 17
        if mode == "history-summary-size":
            summary["summary"] = ["a" * (64 * 1024), "b"]
        if mode == "history-summary-empty":
            summary["summary"] = []
        if mode == "history-summary-wrong-type":
            summary["summary"] = ["first", {"text": "second"}]
        if mode == "history-summary-duplicate-id":
            summary["id"] = "reply-2"
        turns[1]["items"][1]["phase"] = "commentary" if mode == "history-summary-commentary" else "final_answer"
        turns[1]["items"].insert(2 if mode == "history-summary-order" else 1, summary)
        if mode in ("history-summary-legacy", "history-summary-pages", "history-split-summary"):
            turns[1]["items"].insert(2, {
                "type": "reasoning", "id": "summary-2-next",
                "summary": ["Later. ", "Done."], "content": [],
            })
        if mode == "history-raw-reasoning":
            turns[1]["items"].insert(2, dict(summary, id="private-reasoning",
                                            content=["Unsupported raw content"]))
        if mode.startswith("history-summary-items-"):
            turns[1]["items"][1:1] = [dict(summary, id=f"extra-summary-{i}") for i in range(6)]
    if mode == "history-text-limit":
        turns[1]["items"][1]["text"] = "x" * (64 * 1024 + 1)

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
            if history_mode:
                assert tid == source
                if paged_history:
                    thread["historyMode"] = "paginated"
                    assert not p["includeTurns"]
                else:
                    # Older app servers do not advertise a history mode.
                    del thread["historyMode"]
                if mode == "history-other-thread":
                    thread["id"] = "fixture-found-a-different-thread"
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
        elif method == "thread/items/list":
            assert paged_history
            assert p["threadId"] == source and p["sortDirection"] == "asc"
            offset = int(p.get("cursor", "0"))
            items = [
                {"turnId": turn["id"], "item": item, "completedAtMs": 42}
                for turn in turns for item in turn["items"]
            ]
            if mode == "history-missing-item":
                items.pop()
            elif mode == "history-open-item":
                items[-1]["completedAtMs"] = None
            elif mode == "history-undated-item":
                del items[-1]["completedAtMs"]
            elif mode == "history-split-summary":
                items[3]["turnId"] = "turn-1"
            cursor = str(offset + 1) if offset + 1 < len(items) else None
            if mode == "history-cursor":
                cursor = "1"
            reply = {"data": items[offset : offset + 1], "nextCursor": cursor}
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
        if mode == "history-truncated" and method == "thread/read" and p["includeTurns"]:
            print(json.dumps({"id": frame["id"], "result": reply}), end="", flush=True)
            sys.exit(0)
        print(json.dumps({"id": frame["id"], "result": reply}), flush=True)
