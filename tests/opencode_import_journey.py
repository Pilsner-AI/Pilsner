#!/usr/bin/env python3
"""Check OpenCode history isolation and durable imports without a vendor account."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

from agent_import_journey import fixture
from mcp_fixture import FixtureHost


def provider(root, args):
    assert args[0] == "--pure"
    with (root / "calls").open("a") as stream:
        print(json.dumps(args[1:]), file=stream)
    cwd = str(root / "checkout")
    if args[1:] == ["session", "list", "--format", "json", "--max-count", "200"]:
        print(json.dumps([
            {"id": "ses_valid", "directory": cwd, "title": "Review notes", "updated": 5000},
            {"id": "ses_foreign", "directory": str(root / "other"), "title": "Private title",
             "updated": 6000},
        ]))
        return
    assert args[1] == "export" and len(args) == 3
    session = args[2]
    info = {"id": session, "directory": cwd, "title": "Review notes"}
    user = {"id": "msg_user", "role": "user", "sessionID": session}
    assistant = {"id": "msg_answer", "role": "assistant", "sessionID": session,
                 "parentID": user["id"], "time": {"completed": 5000}, "finish": "stop"}
    def message(row, text):
        return {"info": row, "parts": [{"sessionID": session, "messageID": row["id"],
                                          "type": "text", "text": text}]}
    messages = [message(user, "Initial request"), message(assistant, "Saved answer")]
    if session == "ses_foreign":
        info["directory"] = str(root / "other")
    elif session == "ses_incomplete":
        messages.pop()
    elif session == "ses_mixed":
        messages[-1]["parts"][0]["sessionID"] = "ses_other"
    elif session == "ses_error":
        assistant["error"] = {"message": "Private provider error"}
    elif session == "ses_reverted":
        info["revert"] = {"messageID": user["id"]}
    else:
        assert session == "ses_valid"
    print(json.dumps({"info": info, "messages": messages}))


def exercise(binary, root):
    home, checkout, config, env = fixture(root)
    config["providers"]["codex"] = {"disabled": True}
    config["providers"]["opencode"] = {
        "command": sys.executable, "probe": False, "defaultModeId": "build",
        "args": ["-B", str(Path(__file__).resolve()), "--fixture", str(root)],
    }
    (home / "config.json").write_text(json.dumps(config))
    def cli(*args, ok=True, cwd=checkout):
        result = subprocess.run([binary, "--home", home, "--json", *args], cwd=cwd, env=env,
                                capture_output=True, text=True, timeout=40)
        assert (result.returncode == 0) == ok, (args, result.returncode, result.stderr)
        assert "Private" not in result.stdout + result.stderr
        if ok:
            return json.loads(result.stdout)
        assert not result.stdout and result.stderr

    listed = ("agent", "sessions", "--provider", "opencode")
    attach = ("agent", "import", "ses_valid", "--provider", "opencode")
    calls = root / "calls"
    with FixtureHost(binary, home, env) as host:
        host.start()
        cli(*listed, "--all", ok=False)
        cli(*attach, ok=False)
        assert not calls.exists()
        workspace = cli("workspace", "create", checkout)["id"]
        cli("workspace", "create", root / "other")
        rows = cli(*listed, "--query", "review")["entries"]
        assert [r["providerHandleId"] for r in rows] == ["ses_valid"]
        assert rows[0]["cwd"] == str(checkout)
        assert cli(*listed, "--since", "1970-01-01T00:00:06Z")["entries"] == []
        assert "export" not in calls.read_text()
        cli(*attach, "--new-workspace", ok=False)
        cli(*attach, cwd=root / "other", ok=False)
        for suffix in ("foreign", "incomplete", "mixed", "error", "reverted"):
            cli("agent", "import", "ses_" + suffix, "--provider", "opencode", ok=False)
        assert cli("rpc", "agent.list", "{}") == []
        receipt = cli("--key", "open-import", *attach, "--workspace-id", workspace)
        assert receipt["provider"] == "opencode" and receipt["status"] == "created"
        assert cli(*listed)["entries"] == []
        history = cli("logs", receipt["agentId"])
        assert [r["data"]["text"] for r in history if "text" in r["data"]] == [
            "Initial request", "Saved answer"]
        host.restart()
        before = calls.read_bytes()
        assert cli("--key", "open-import", "import", "ses_valid", "--provider", "opencode") == receipt
        cli("--key", "open-import", "import", "ses_mixed", "--provider", "opencode", ok=False)
        assert calls.read_bytes() == before
        cli("--key", "other-key", *attach, ok=False)
        assert len(cli("rpc", "agent.list", "{}")) == 1
    print("PASS: OpenCode checkout ownership, complete turns, no prompts, duplicate refusal and restart replay")


if __name__ == "__main__":
    if sys.argv[1] == "--fixture":
        provider(Path(sys.argv[2]), sys.argv[3:])
    else:
        with tempfile.TemporaryDirectory(prefix="pilsner-open-import-") as work:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(work).resolve())
