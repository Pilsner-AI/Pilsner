"""Only accepts initialize and thread/list; all homes and rows are synthetic."""
import json
import os
import sys

assert sys.argv[1:] == ["app-server"]
mode = os.environ["CODEX_DISCOVERY_MODE"]
cwd = os.getcwd()

def row(id, path=cwd, **fields):
    return {"id": id, "cwd": path, **fields}

def reply(req, **fields):
    print(json.dumps({"jsonrpc": "2.0", "id": req["id"], **fields}), flush=True)

page = 0
with open("discovery.jsonl", "a", encoding="utf-8") as journal:
    for line in sys.stdin:
        req = json.loads(line)
        method = req["method"]
        print(method, file=journal, flush=True)
        if method == "initialize":
            reply(req, result={})
            continue
        if method == "initialized":
            continue
        assert method == "thread/list", req
        assert req["params"] == ({"limit": 64, "sortKey": "updated_at"}
                                 | ({} if mode.startswith("host-") else {"cwd": cwd})
                                 | ({"cursor": str(page)} if page else {})), req
        page += 1
        if mode == "reject":
            reply(req, error={"code": -32603, "message": "private fixture detail"})
            continue
        if mode == "normal":
            if page == 1:
                data = [
                    row("same", name="Visible\n\t\u202ename", updatedAt=42, createdAt=12),
                    row("other", cwd + "-other", name="private fixture detail"),
                    row("not-exact", cwd + "/."),
                    {"id": "no-cwd", "name": "private fixture detail"},
                    row("unnamed", preview="private fixture detail", turns=["private fixture detail"]),
                ]
                result = {"data": data, "nextCursor": str(page)}
            else:
                result = {"data": [
                    row("same", name="Duplicate"),
                    row("later", name="\u754c" * 400, createdAt=21),
                ]}
        elif mode == "host-allowed":
            if page == 1:
                data = [row("first", cwd + "/first"),
                        row("anchor-with-private-name", name="private fixture detail"),
                        row("alias", cwd + "/first/."),
                        {"id": "no-path", "name": "private fixture detail"}]
                result = {"data": data, "nextCursor": "1"}
            else:
                result = {"data": [
                    row("second", cwd + "/second", createdAt=7, preview="private fixture detail"),
                    row("first", cwd + "/first"),
                    row("other", cwd + "/first-neighbor", name="private fixture detail"),
                ]}
        elif mode == "host-page-cap":
            result = {"data": [row(str(page), cwd + "/unrelated")], "nextCursor": str(page)}
        elif mode == "many":
            result = {"data": [row(str(64 * (page - 1) + i)) for i in range(64)],
                      "nextCursor": str(page)}
        elif mode == "bounded":
            result = {"data": [row(str(page), cwd + "-other")], "nextCursor": str(page)}
        elif mode == "cursor-cycle":
            result = {"data": [row(str(page))], "nextCursor": "1"}
        elif mode == "empty-page":
            result = {"data": [], "nextCursor": "1"}
        elif mode == "wrong-cwd":
            result = {"data": [row("repeated", cwd if page == 1 else cwd + "-other")],
                      "nextCursor": "1" if page == 1 else None}
        elif mode == "bad-cwd":
            result = {"data": [row("bad", "relative")]}
        elif mode == "bad-title":
            result = {"data": [row("bad", name=42)]}
        elif mode == "bad-time":
            result = {"data": [row("bad", updatedAt=-1)]}
        elif mode == "bad-id":
            result = {"data": [row(" bad ")]}
        elif mode == "bad-data":
            result = {"data": {"id": "bad"}}
        elif mode == "oversized":
            result = {"data": [row(str(i)) for i in range(65)]}
        else:
            raise AssertionError(mode)
        reply(req, result=result)
