#!/usr/bin/env python3
"""Verify paired MCP activity against two disposable daemons and a real relay."""

from contextlib import ExitStack, closing
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost


PRIVATE = "fixture-activity-private-"
QUESTION = "Public question for synthetic provider"
ANSWER = "Fixture reply: " + QUESTION
MODE = "review"


def seed_timeline(home, agent):
    # The synthetic provider supplies the first visible turn. Seed a long tail and
    # normalized private events while the destination is stopped.
    public = []
    entries = []
    for index in range(52):
        user = f"Public question {index:02d}"
        assistant = f"Public answer {index:02d}"
        public.extend((user, assistant))
        entries.extend((
            ("user_message", {"text": user, "attachments": [{"path": PRIVATE + "attachment"}]}),
            ("assistant_message", {"text": assistant, "nativeMessageId": PRIVATE + "message"}),
        ))
    entries.extend((
        ("reasoning_delta", {"text": PRIVATE + "reasoning"}),
        ("tool_call", {"callId": PRIVATE + "tool-id", "name": PRIVATE + "tool-name",
                       "status": "completed", "detail": {"result": PRIVATE + "tool-detail"}}),
        ("permission_requested", {"requestId": PRIVATE + "permission",
                                  "toolName": PRIVATE + "permission-tool"}),
        ("native", {"nativeSessionId": PRIVATE + "native"}),
        ("error", {"message": PRIVATE + "diagnostic"}),
        ("failed", {"message": PRIVATE + "failure"}),
    ))
    with closing(sqlite3.connect(home / "data/pilsner.db")) as db, db:
        maximum, = db.execute(
            "SELECT COALESCE(max(seq), 0) FROM timeline WHERE agent_id=?", (agent,),
        ).fetchone()
        db.executemany(
            "INSERT INTO timeline (agent_id, seq, kind, data) VALUES (?, ?, ?, ?)",
            [(agent, maximum + index, kind, json.dumps(data))
             for index, (kind, data) in enumerate(entries, 1)],
        )
        retired = maximum + len(entries) + 1
        db.execute(
            "INSERT INTO timeline (agent_id, seq, kind, data, retired_by) VALUES (?, ?, ?, ?, ?)",
            (agent, retired, "assistant_message", json.dumps({"text": PRIVATE + "retired"}),
             retired + 1),
        )
        db.execute(
            "INSERT INTO timeline (agent_id, seq, kind, data) VALUES (?, ?, ?, ?)",
            (agent, retired + 1, "rewind", json.dumps({"retireFromSeq": retired})),
        )
    return public


def check_private(reply, secrets):
    encoded = json.dumps(reply, ensure_ascii=False)
    assert not any(secret in encoded for secret in secrets), "Pairing or activity data leaked"


def exercise(binary, root):
    mcp = binary.with_name("pilsner-mcp")
    relay_bin = binary.with_name("pilsner-relay")
    assert mcp.is_file() and relay_bin.is_file(), "Build the MCP and relay companions"
    manager, destination = root / "manager", root / "destination"
    env = {
        "PATH": os.defpath, "HOME": str(root), "LANG": "C.UTF-8",
        "TMPDIR": str(root), "TOKIO_WORKER_THREADS": "2",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
    }
    synthetic = Path(__file__).resolve().with_name("sdk_agents_journey.py")
    providers = {
        "codex": {
            "command": sys.executable, "args": ["-B", str(synthetic), "--provider"],
            "probe": False, "models": [{"id": "fixture-model", "label": "Fixture", "isDefault": True}],
            "modes": [{"id": mode, "label": mode.title(), "args": []} for mode in ("review", "write")],
        },
        **{name: {"disabled": True, "probe": False}
           for name in ("claude", "copilot", "omp", "opencode", "pi")},
    }
    secrets = [PRIVATE, "pilsner-invite-v1."]

    def start(home, **config):
        home.mkdir(mode=0o700)
        (home / "config.json").write_text(json.dumps({
            "listen": "127.0.0.1:0", "providers": providers, **config,
        }), encoding="utf-8")
        daemon = stack.enter_context(FixtureHost(binary, home, env))
        endpoint = daemon.start()
        secrets.append((home / "runtime/local-credential").read_text().strip())
        return daemon, endpoint["serverId"]

    def cli(home, *args, stdin=None):
        proc = subprocess.run(
            [binary, "--home", home, "--json", *args], input=stdin, env=env,
            capture_output=True, text=True, timeout=25,
        )
        assert proc.returncode == 0, f"Fixture CLI {args[0]} failed"
        return json.loads(proc.stdout)

    def rpc(home, action, **args):
        return cli(home, "rpc", action, json.dumps(args))

    def tool(home, name, arguments, *, workspace=None, caller=None, refused=False, paired=False):
        requests = [
            {"id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": {"name": "paired-activity-fixture", "version": "1"},
            }},
            {"id": 2, "method": "tools/call", "params": {"name": name, "arguments": arguments}},
        ]
        payload = "".join(json.dumps({"jsonrpc": "2.0", **req}) + "\n" for req in requests)
        proc = subprocess.run(
            [mcp, "--home", home, "--cli", binary]
            + (["--workspace-id", workspace] if workspace else []),
            env={**env, **({"PILSNER_AGENT_ID": caller} if caller else {})},
            input=payload, capture_output=True, text=True, timeout=25,
        )
        assert proc.returncode == 0, "Fixture MCP process failed"
        responses = [json.loads(line) for line in proc.stdout.splitlines()]
        assert [reply["id"] for reply in responses] == [1, 2], "MCP reply correlation failed"
        reply = responses[1]
        if paired:
            check_private(reply, secrets)
        result = reply.get("result", {})
        if refused:
            assert "error" in reply or result.get("isError") is True, f"{name} admitted a refused read or write"
            assert "structuredContent" not in result, "Refused MCP request returned host data"
            return
        assert result.get("isError") is False, f"{name} failed"
        structured = result["structuredContent"]
        assert json.loads(result["content"][0]["text"]) == structured
        return structured

    def activity(home, agent, **args):
        return tool(home, "get_agent_activity", {"agentId": agent, **args})

    def remote(agent, /, *, workspace=None, caller=None, refused=False, **args):
        result = tool(
            manager, "get_agent_activity", {"serverId": server, "agentId": agent, **args},
            workspace=workspace, caller=caller, refused=refused, paired=True,
        )
        if not refused:
            assert set(result) == {"agentId", "serverId", "currentModeId", "updateCount", "content"}
            assert result["serverId"] == server and result["agentId"] == agent
            assert result["currentModeId"] == MODE
            assert type(result["updateCount"]) is int
            assert isinstance(result["content"], str)
        return result

    def work(home, name, *, background=False):
        cwd = root / name
        cwd.mkdir()
        options = ("--background",) if background else ()
        record = cli(home, "workspace", "create", cwd, *options)
        return record["id"], cwd

    def agent(home, workspace, title):
        return rpc(home, "agent.create", workspaceId=workspace, provider="codex", title=title)["id"]

    def pair(*, interact=False):
        invite = cli(destination, "host", "invite", *(("--interact",) if interact else ()))
        token = invite["invitation"]
        secrets.append(token)
        registration = cli(manager, "host", "pair", "--name", "activity-reader", stdin=token)
        secrets.append(registration["device_id"])
        assert registration["id"] == server
        assert registration["scope"] == ("interact" if interact else "observe")
        return registration["device_id"]

    with subprocess.Popen(
        [relay_bin, "--listen", "127.0.0.1:0"], stderr=subprocess.PIPE, text=True, env=env,
    ) as relay:
        try:
            ready = relay.stderr.readline().split()
            assert ready and re.fullmatch(r"127\.0\.0\.1:[1-9][0-9]*", ready[-1]), "Loopback relay did not start"
            with ExitStack() as stack:
                _, manager_id = start(manager)
                host, server = start(destination, relayUrl="ws://" + ready[-1])
                assert manager_id != server

                local_workspace, _ = work(manager, "local-workspace")
                local_agent = agent(manager, local_workspace, "Local activity")
                local = activity(manager, local_agent[:16], limit=0)
                assert local == {
                    "agentId": local_agent, "currentModeId": None, "updateCount": 0,
                    "content": "Showing all 0 activities\n\nNo activity to display.",
                }

                workspace, cwd = work(destination, "remote-workspace")
                title = "Remote activity fixture"
                remote_agent = agent(destination, workspace, title)
                archived = agent(destination, workspace, "Archived activity")
                rpc(destination, "agent.archive", id=archived)
                hidden_workspace, _ = work(destination, "background-workspace", background=True)
                hidden = agent(destination, hidden_workspace, "Background activity")
                assert tool(destination, "set_agent_mode", {"agentId": remote_agent, "modeId": MODE}) == {
                    "success": True, "newMode": MODE,
                }

                rpc(destination, "agent.send", id=remote_agent, prompt=QUESTION)
                deadline = time.monotonic() + 20
                while time.monotonic() < deadline:
                    if ANSWER in activity(destination, remote_agent)["content"]:
                        if rpc(destination, "agent.get", id=remote_agent)["status"] == "idle":
                            break
                    time.sleep(0.05)
                else:
                    raise AssertionError("Synthetic activity turn did not finish")

                # The reply may contain the public agent ID, but not its native thread or workspace.
                secrets.extend((workspace, str(cwd), "thread-" + remote_agent))
                pair()
                first = remote(remote_agent)
                assert QUESTION in first["content"] and ANSWER in first["content"]
                assert first["updateCount"] >= 2

                host.stop()
                public = seed_timeline(destination, remote_agent)
                assert host.start()["serverId"] == server

                default = remote(remote_agent)
                assert default == remote(remote_agent, limit=20)
                latest = remote(remote_agent, limit=1)
                maximum = remote(remote_agent, limit=100)
                for result, limit in ((default, 20), (latest, 1), (maximum, 100)):
                    content = result["content"]
                    assert [text for text in public if text in content] == public[-limit:], (
                        f"Paired activity did not include exactly the latest {limit} public entries"
                    )
                    assert result["updateCount"] == limit
                    for label in ("[Thought]", "[Tool]", "[Shell]", "[Error]"):
                        assert label not in content, "Nonpublic entry appeared in paired activity"

                for invalid in (0, -1, 101, 1.5, 1.0, True, "1", None):
                    remote(remote_agent, limit=invalid, refused=True)
                for invalid in (remote_agent[:16], remote_agent.upper(), f" {remote_agent} ",
                                title, local_agent, archived, hidden):
                    remote(invalid, refused=True)
                remote(remote_agent, workspace=local_workspace, refused=True)
                remote(remote_agent, caller=local_agent, refused=True)
                assert activity(manager, local_agent[:16], limit=0) == local

                cli(manager, "host", "disable", server)
                remote(remote_agent, refused=True)
                cli(manager, "host", "enable", server)
                assert remote(remote_agent) == default

                # Even an Interact registration must not enable a remote mode change.
                device = pair(interact=True)
                assert remote(remote_agent) == default
                tool(manager, "set_agent_mode", {
                    "serverId": server, "agentId": remote_agent, "modeId": "write",
                }, refused=True, paired=True)
                assert remote(remote_agent)["currentModeId"] == MODE
                assert cli(destination, "host", "revoke", device)["revoked"] is True
                remote(remote_agent, refused=True)
        finally:
            if relay.poll() is None:
                relay.terminate()
                try:
                    relay.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    relay.kill()
                    relay.wait(timeout=5)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-mcp-paired-activity-") as temp:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(temp))
    print("PASS: paired MCP activity limits, public projection, scope and revocation.")
