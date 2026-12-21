#!/usr/bin/env python3
"""Import synthetic idle threads through both local interfaces without sending a turn."""
import argparse
import json
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


def provider(root, sdk=False):
    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        with (root / "calls").open("a") as output:
            print(method, file=output)
        if method == "initialized":
            continue
        if method == "initialize":
            result = {"userAgent": "codex/0.159.0"}
        elif method == "thread/list":
            if "cwd" in request["params"]:
                assert request["params"]["cwd"] == os.getcwd()
            checkout = str(root / "checkout")
            if sdk:
                result = {"data": [
                    {"id": handle, "name": handle, "cwd": checkout, "updatedAt": 600,
                     "preview": "Synthetic hidden preview"}
                    for handle in ("sdk-release", "sdk-main")
                ]}
                print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)
                continue
            result = {"data": [
                {"id": "native-one", "name": "Attached", "cwd": checkout, "updatedAt": 1000},
                {"id": "unrelated", "name": "Private title", "cwd": str(root / "other"), "updatedAt": 2000},
                {"id": "older", "name": "Older thread", "cwd": checkout, "createdAt": 300},
                {"id": "native-two", "name": "Review fix", "cwd": checkout, "updatedAt": 500,
                 "preview": "Private prompt"},
            ]}
        else:
            assert method == "thread/read", method
            params = request["params"]
            thread = params["threadId"]
            description = {"id": thread, "cwd": os.getcwd(), "status": {"type": "idle"}}
            if thread == "wrong-directory":
                description["cwd"] = str(root / "other")
            if thread == "missing-directory":
                del description["cwd"]
            if params["includeTurns"]:
                if thread == "changed-directory":
                    description["cwd"] = str(root / "other")
                description["turns"] = [{
                    "id": "saved-" + thread,
                    "status": "inProgress" if thread == "unfinished" else "completed",
                    "items": [
                        {"type": "userMessage", "id": "user", "content": [{"type": "text", "text": "Find the bug"}]},
                        {"type": "reasoning", "id": "summary", "summary": ["Checked ", "the index"], "content": []},
                        {"type": "agentMessage", "id": "assistant", "text": "An off-by-one in the index."},
                    ],
                }]
            result = {"thread": description}
        print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)


def fixture(root, sdk=False):
    home = root / "home"
    checkout = root / "checkout"
    for folder in [home, checkout, root / "other"]:
        folder.mkdir(mode=0o700)
    config = {"listen": "127.0.0.1:0", "providers": {
        "codex": {"command": sys.executable, "probe": False,
                  "args": ["-B", str(Path(__file__).resolve()), "--provider-sdk" if sdk else "--provider", str(root)]},
        **{provider: {"disabled": True} for provider in ("claude", "pi", "omp", "copilot", "opencode")},
    }}
    (home / "config.json").write_text(json.dumps(config))
    env = {"HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "PATH": os.defpath, "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1"}
    return home, checkout, config, env


def run(binary, root):
    home, checkout, config, env = fixture(root)

    def call(*args, success=True):
        reply = subprocess.run([binary, "--home", home, "--json", *args], cwd=checkout, env=env,
                               text=True, capture_output=True, timeout=60)
        assert (reply.returncode == 0) == success, (args, reply.returncode, reply.stderr)
        if success:
            return json.loads(reply.stdout)
        assert not reply.stdout and reply.stderr

    def attach(thread, key, **options):
        return call("--key", key, "agent", "import", thread, "--provider", "codex",
                    "--label", "task=review", **options)

    def calls():
        return (root / "calls").read_text().splitlines()

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        attach("no-workspace", "first", success=False)
        assert not (root / "calls").exists()
        assert call("agent", "sessions", "--all")["entries"] == []
        assert not (root / "calls").exists()
        wid = call("workspace", "create", checkout)["id"]
        assert "Private" not in json.dumps(call("agent", "sessions", "--all"))
        other = call("workspace", "create", root / "other")["id"]
        before_global = calls()
        global_list = call("agent", "sessions", "--all")
        assert global_list["entries"][0]["providerHandleId"] == "unrelated"
        assert global_list["entries"][0]["cwd"] == str(root / "other")
        assert calls()[len(before_global):].count("initialize") == 1
        call("rpc", "workspace.archive", json.dumps({"id": other}))
        assert "Private" not in json.dumps(call("agent", "sessions", "--all"))
        page = call("agent", "sessions", "--workspace-id", wid, "--query", "review", "--limit", "1")
        assert [row["providerHandleId"] for row in page["entries"]] == ["native-two"]
        assert "Private" not in json.dumps(page) and "thread/read" not in calls()
        call("agent", "sessions", "--workspace-id", "other", success=False)
        assert call("agent", "sessions", "--since", "1970-01-01T00:16:41Z")["entries"] == []
        for flag, expected in [("--quiet", "native-two"), ("--format=table", "Review fix")]:
            listing = subprocess.run([binary, "--home", home, flag, "agent", "sessions", "--query", "review"],
                                     cwd=checkout, env=env, text=True, capture_output=True, check=True, timeout=30)
            assert expected in listing.stdout and "Private" not in listing.stdout
            if flag == "--quiet":
                assert listing.stdout.strip() == expected
        for name in ["wrong-directory", "missing-directory", "changed-directory", "unfinished"]:
            attach(name, name, success=False)
        assert call("rpc", "agent.list", "{}") == []
        receipt = call("--key", "first", "agent", "import", "native-one", "--provider", "codex",
                       "--workspace-id", wid, "--label", "task=review")
        agent = receipt["agentId"]
        assert receipt["title"] == "Find the bug" and receipt["status"] == "created"
        assert receipt["cwd"] == str(checkout)
        card = call("rpc", "agent.get", json.dumps({"id": agent}))
        assert card["sessionId"] == "native-one" and card["labels"] == {"task": "review"}
        assert card["workspaceId"] == wid and card["status"] == "idle"
        before = calls()
        assert call("--key", "first", "import", "native-one", "--provider", "codex", "--label", "task=review") == receipt
        attach("different", "first", success=False)
        assert calls() == before
        attach("native-one", "duplicate", success=False)
        with Wire(endpoint["listen"], (home / "runtime/local-credential").read_text().strip(), "fixture-import") as wire:
            assert wire.server_info["features"]["importSessionWorkspaceTarget"] is True
            assert wire.server_info["features"]["importSessionSearch"] is True

            def listing(rid, *, denied=False, **fields):
                defaults = {"cwd": str(checkout), "providers": ["codex"]}
                wire.send("fetch_recent_provider_sessions_request", requestId=rid, **(defaults | fields))
                kind = "rpc_error" if denied else "fetch_recent_provider_sessions_response"
                return wire.receive(kind, rid, timeout=25)

            before = calls()
            assert listing("no-other", providers=["claude"])["entries"] == []
            for rid, fields in [("wide", {"limit": 201}), ("unregistered", {"cwd": str(root / "other")}),
                                ("bad-since", {"since": "yesterday"})]:
                assert listing(rid, denied=True, **fields)["code"] == "session_listing_failed"
            assert calls() == before
            found = listing("recent", limit=1)
            assert found["filteredAlreadyImportedCount"] == 1 and len(found["entries"]) == 1
            assert found["entries"][0] == {
                "providerId": "codex", "providerLabel": "Codex", "providerHandleId": "native-two",
                "title": "Review fix", "cwd": str(checkout), "lastActivityAt": "1970-01-01T00:08:20.000Z",
                "firstPromptPreview": None, "lastPromptPreview": None,
            }
            assert listing("by-title", query="  ReVieW  ")["entries"] == found["entries"]
            assert listing("by-id", query="NATIVE-TWO")["entries"] == found["entries"]
            assert listing("by-date", since="1970-01-01T00:08:21Z")["entries"] == []
            assert "Private" not in json.dumps(listing("all", limit=200))
            assert "thread/read" not in calls()[len(before):]
            request = {"requestId": "second", "providerId": "codex", "providerHandleId": "native-two",
                       "cwd": str(checkout), "workspaceId": wid}
            wire.send("import_agent_request", **request)
            result = wire.receive("status", "second", timeout=25)
            assert result["status"] == "agent_resumed" and result["timelineSize"] == 3, result
            assert result["agent"]["id"] == result["agentId"] != agent
            assert result["agent"]["workspaceId"] == wid
            remaining = listing("after-import")
            assert remaining["filteredAlreadyImportedCount"] == 2
            assert [row["providerHandleId"] for row in remaining["entries"]] == ["older"]
            before = calls()
            wire.send("import_agent_request", **request)
            assert wire.receive("status", "second", timeout=25)["agentId"] == result["agentId"]
            wire.send("import_agent_request", **{**request, "requestId": "wrong", "workspaceId": "not-a-workspace"})
            failed = wire.receive("status", "wrong")
            assert failed["status"] == "agent_create_failed" and failed["errorCode"] == "AGENT_IMPORT_FAILED"
            assert "not-a-workspace" not in failed["error"] and str(checkout) not in failed["error"]
            assert calls() == before
            wire.send("import_agent_request", **{**request, "requestId": "bad-history",
                                               "providerHandleId": "wrong-directory"})
            refused = wire.receive("status", "bad-history", timeout=25)
            assert refused["status"] == "agent_create_failed" and refused["error"] == failed["error"]
            assert len(call("rpc", "workspace.list", "{}")) == 1
            duplicate = {"requestId": "fresh", "providerId": "codex", "providerHandleId": "unfinished",
                         "cwd": str(checkout), "newWorkspace": True}
            wire.send("import_agent_request", **duplicate)
            assert wire.receive("status", "fresh", timeout=25)["status"] == "agent_create_failed"
            assert len(call("rpc", "workspace.list", "{}")) == 1
            assert len(call("rpc", "agent.list", "{}")) == 2
            duplicate["providerHandleId"] = "older"
            wire.send("import_agent_request", **duplicate)
            fresh = wire.receive("status", "fresh", timeout=25)
            assert fresh["status"] == "agent_resumed" and fresh["agent"]["workspaceId"] != wid
            assert fresh["agent"]["cwd"] == str(checkout)
            assert len(call("rpc", "workspace.list", "{}")) == 2
            before = calls()
            wire.send("import_agent_request", **duplicate)
            assert wire.receive("status", "fresh", timeout=25)["agentId"] == fresh["agentId"]
            assert attach("native-one", "first") == receipt
            assert calls() == before

            def create(_):
                return call("--key", "race", "agent", "import", "native-race", "--provider", "codex",
                            "--new-workspace")

            with ThreadPoolExecutor(max_workers=2) as workers:
                left, right = workers.map(create, range(2))
            assert left == right
            assert len(call("rpc", "workspace.list", "{}")) == 3
            assert len(call("rpc", "agent.list", "{}")) == 4
            before = calls()
        config["providers"]["codex"] = {"disabled": True}
        (home / "config.json").write_text(json.dumps(config))
        host.restart()
        assert attach("native-one", "first") == receipt
        assert call("--key", "race", "import", "native-race", "--provider", "codex", "--new-workspace") == left
        call("--key", "race", "import", "native-race", "--provider", "codex", success=False)
        assert calls() == before
        assert len(call("rpc", "agent.list", "{}")) == 4
        assert len(call("rpc", "workspace.list", "{}")) == 3
        rows = call("rpc", "agent.logs", json.dumps({"id": agent}))
        assert [row["data"]["text"] for row in rows if "text" in row["data"]] == [
            "Find the bug", "Checked the index", "An off-by-one in the index.",
        ]
        assert set(calls()) <= {"initialize", "initialized", "thread/list", "thread/read"}
        print("PASS: scoped CLI and graphical discovery, private previews, attachment filtering, restart replay, no prompt sent")


def qualify_sdk(binary, root, sdk):
    home, checkout, _, env = fixture(root, sdk=True)
    node = shutil.which("node")
    assert node, "Node required for the pinned SDK checks"
    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        project = subprocess.run(
            [binary, "--home", home, "--json", "workspace", "create", checkout],
            cwd=checkout, env=env, capture_output=True, check=True, timeout=30,
        )
        wid = json.loads(project.stdout)["id"]
        credential = (home / "runtime/local-credential").read_text().strip()
        audit = root / "calls"
        subprocess.run(
            [node, Path(__file__).with_name("agent_import_codec.mjs"), *sdk, endpoint["listen"],
             wid, checkout, root / "other", audit],
            env={**env, "IMPORT_FIXTURE_CREDENTIAL": credential}, check=True, timeout=180,
        )
        providers = audit.read_text().splitlines()
        assert set(providers) <= {"initialize", "initialized", "thread/list", "thread/read"}
        agents = subprocess.run(
            [binary, "--home", home, "--json", "rpc", "agent.list", "{}"],
            cwd=checkout, env=env, capture_output=True, check=True, timeout=30,
        )
        rows = json.loads(agents.stdout)
        assert len(rows) == 2
        assert {row["sessionId"] for row in rows} == {"sdk-release", "sdk-main"}
        assert all(row["workspaceId"] == wid and row["status"] == "idle" for row in rows)


if __name__ == "__main__":
    if len(sys.argv) >= 3 and sys.argv[1] in ("--provider", "--provider-sdk"):
        provider(Path(sys.argv[2]), sdk=sys.argv[1] == "--provider-sdk")
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("binary", type=Path)
        parser.add_argument("--sdk", type=Path, nargs=3)
        args = parser.parse_args()
        if not __debug__:
            parser.error("Python assertions required")
        os.umask(0o077)
        binary = args.binary.resolve(strict=True)
        with tempfile.TemporaryDirectory(prefix="pilsner-import-") as temp:
            run(binary, Path(temp).resolve())
        if args.sdk:
            with tempfile.TemporaryDirectory(prefix="pilsner-import-sdk-") as temp:
                qualify_sdk(binary, Path(temp).resolve(), args.sdk)
