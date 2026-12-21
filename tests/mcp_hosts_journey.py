#!/usr/bin/env python3
"""Exercise MCP discovery against a real paired destination on loopback."""

from contextlib import ExitStack
import json
import os
import sqlite3
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost


def exercise(binary, root):
    mcp = binary.with_name("pilsner-mcp")
    relay_bin = binary.with_name("pilsner-relay")
    assert mcp.is_file() and relay_bin.is_file(), "Build the MCP and relay companions"
    local = root / "local"
    destination = root / "destination"
    env = {
        "PATH": os.defpath,
        "HOME": str(root),
        "LANG": "C.UTF-8",
        "TOKIO_WORKER_THREADS": "2",
        "TMPDIR": str(root),
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
    }

    def cli(home, *args, data=None, fails=False):
        reply = subprocess.run(
            [binary, "--home", home, "--json", *args], input=data, env=env,
            capture_output=True, text=True, timeout=20,
        )
        # Pairing data is supplied via stdin and must never be printed.
        assert (reply.returncode != 0) == fails, (args, reply.returncode)
        if not fails:
            return json.loads(reply.stdout)

    def start(home, **options):
        home.mkdir(mode=0o700)
        (home / "config.json").write_text(json.dumps({
            "listen": "127.0.0.1:0",
            "providers": {name: {"disabled": True, "probe": False}
                          for name in ("claude", "copilot", "omp", "opencode", "pi")},
            **options,
        }))
        host = stack.enter_context(FixtureHost(binary, home, env))
        return host, host.start()["serverId"]

    def request(method, params, version="2025-06-18", workspace=None):
        messages = [
            {"id": 1, "method": "initialize", "params": {
                "protocolVersion": version, "capabilities": {},
                "clientInfo": {"name": "host-directory-fixture", "version": "1"},
            }},
            {"id": 2, "method": method, "params": params},
        ]
        batch = "".join(json.dumps({"jsonrpc": "2.0", **message}) + "\n" for message in messages)
        reply = subprocess.run(
            [mcp, "--home", local, "--cli", binary],
            env={**env, **({"PILSNER_WORKSPACE_ID": workspace} if workspace else {})}, input=batch,
            capture_output=True, text=True, timeout=20,
        )
        assert reply.returncode == 0, "MCP fixture process failed"
        responses = [json.loads(line) for line in reply.stdout.splitlines()]
        assert [r["id"] for r in responses] == [1, 2], responses
        return responses[1]

    def directory(version="2025-06-18"):
        result = request("tools/call", {"name": "list_hosts"}, version)["result"]
        assert result["isError"] is False
        content = json.loads(result["content"][0]["text"])
        if version == "2025-06-18":
            assert result["structuredContent"] == content
        else:
            assert "structuredContent" not in result
        return content

    def call(tool, args=None, *, workspace=None):
        params = {"name": tool}
        if args is not None:
            params["arguments"] = args
        return request("tools/call", params, workspace=workspace)

    def payload(tool, args=None, *, workspace=None):
        reply = call(tool, args, workspace=workspace)
        assert "error" not in reply and reply["result"]["isError"] is False, f"{tool} failed"
        content = json.loads(reply["result"]["content"][0]["text"])
        assert reply["result"]["structuredContent"] == content
        return content

    def denied(tool, args, *, workspace=None):
        reply = call(tool, args, workspace=workspace)
        assert "error" in reply or reply["result"].get("isError") is True, f"{tool} admitted invalid scope"
        return reply

    private = "MCP-PAIRED-FIXTURE-PRIVATE"
    fixture = Path(__file__).resolve().with_name("sdk_agents_journey.py")
    provider = {"codex": {"command": "/usr/bin/python3", "probe": False,
                          "args": ["-B", str(fixture), "--provider"],
                          "models": [{"id": "fixture-model", "label": "Fixture", "isDefault": True}]}}

    def seed(home, name, *, background=False):
        checkout = root / name
        checkout.mkdir(mode=0o700)
        flags = ["--background"] if background else []
        workspace = cli(home, "workspace", "create", checkout, *flags)["id"]
        args = {"workspaceId": workspace, "provider": "codex", "title": name,
                "labels": {"fixture": private + "-label"}, "metadata": {"fixture": private + "-metadata"}}
        agent = cli(home, "rpc", "agent.create", json.dumps(args))["id"]
        return workspace, agent

    def check_clean(reply, *secrets):
        text = json.dumps(reply)
        for sensitive in (private, "pilsner-invite-v1.", *secrets):
            assert sensitive not in text, "MCP paired read exposed a private value"
        def fields(value):
            if isinstance(value, dict):
                yield from value
                for item in value.values():
                    yield from fields(item)
            if isinstance(value, list):
                for item in value:
                    yield from fields(item)
        blocked = {"labels", "metadata", "permissions", "pendingPermissions", "sessionId",
                   "nativeSessionId", "handle", "persistence", "provenance", "deviceId", "token"}
        assert blocked.isdisjoint(fields(reply)), "MCP paired read exposed a private field"

    with ExitStack() as stack, subprocess.Popen(
        [relay_bin, "--listen", "127.0.0.1:0"], stderr=subprocess.PIPE, text=True, env=env,
    ) as relay:
        try:
            address = relay.stderr.readline().strip().split()[-1]
            assert address.startswith("127.0.0.1:")
            local_host, self_id = start(local, providers=provider)
            local_workspace, local_agent = seed(local, "Local workspace")
            self_only = {"self": {"serverId": self_id, "label": "Pilsner"}, "hosts": []}
            tools = request("tools/list", {})["result"]["tools"]
            host_tool, = (tool for tool in tools if tool["name"] == "list_hosts")
            assert host_tool["annotations"]["readOnlyHint"] is True
            assert host_tool["inputSchema"]["additionalProperties"] is False
            rejected = request("tools/call", {"name": "list_hosts", "arguments": {"serverId": self_id}})
            assert rejected["error"]["code"] == -32602
            assert directory() == self_only
            assert cli(local, "host", "list") == []
            assert not (local / "identities/links").exists()

            _, dest_id = start(destination, relayUrl="ws://" + address, providers=provider)
            remote_workspace, remote_agent = seed(destination, "Remote workspace")
            background_workspace, background_agent = seed(destination, "Hidden workspace", background=True)
            _, archived_agent = seed(destination, "Archived agent workspace")
            cli(destination, "agent", "archive", archived_agent)
            invite = cli(destination, "host", "invite")["invitation"]
            paired = cli(local, "host", "pair", "--name", "fixture-device",
                         "--label", "Build computer", data=invite)
            assert paired["id"] == dest_id
            assert paired["label"] == "Build computer"
            devices = cli(destination, "host", "devices")
            assert [device["name"] for device in devices] == ["fixture-device"]
            assert paired["scope"] == "observe"
            token = (local / "runtime/local-credential").read_text().strip()
            secrets = [invite, token, paired["device_id"]]

            for tool, args, field, expected_id in (
                ("list_agents", {}, ("agents", "agentId"), local_agent),
                ("list_workspaces", {}, ("workspaces", "workspaceId"), local_workspace),
                ("inspect_workspace", {"workspaceId": local_workspace}, ("workspaceId",), local_workspace),
                ("get_agent_status", {"agentId": local_agent}, ("snapshot", "id"), local_agent),
            ):
                legacy = payload(tool, args)
                explicit = payload(tool, {**args, "serverId": self_id})
                assert "serverId" not in legacy and explicit == {**legacy, "serverId": self_id}, tool
                if tool.startswith("list_"):
                    assert {entry[field[1]] for entry in legacy[field[0]]} == {expected_id}
                elif len(field) == 1:
                    assert legacy[field[0]] == expected_id
                else:
                    assert legacy[field[0]][field[1]] == expected_id

            def remote_reads():
                listed_agents = payload("list_agents", {"serverId": dest_id})
                listed_workspaces = payload("list_workspaces", {"serverId": dest_id})
                workspace = payload("inspect_workspace", {"serverId": dest_id, "workspaceId": remote_workspace})
                status = payload("get_agent_status", {"serverId": dest_id, "agentId": remote_agent})
                for reply in (listed_agents, listed_workspaces, workspace, status):
                    assert reply["serverId"] == dest_id
                    check_clean(reply, *secrets)
                assert {entry["agentId"] for entry in listed_agents["agents"]} == {remote_agent}
                workspaces = {entry["workspaceId"] for entry in listed_workspaces["workspaces"]}
                assert remote_workspace in workspaces and local_workspace not in workspaces
                assert background_workspace not in workspaces
                assert workspace["workspaceId"] == remote_workspace
                assert status["snapshot"]["id"] == remote_agent

            remote_reads()
            for tool, args in (
                ("list_agents", {"serverId": "srv_missing_fixture"}),
                ("get_agent_status", {"serverId": dest_id, "agentId": local_agent}),
                ("get_agent_status", {"serverId": dest_id, "agentId": remote_agent[:12]}),
                ("get_agent_status", {"serverId": dest_id, "agentId": background_agent}),
                ("get_agent_status", {"serverId": dest_id, "agentId": archived_agent}),
                ("inspect_workspace", {"serverId": dest_id, "workspaceId": background_workspace}),
                ("inspect_workspace", {"serverId": dest_id, "workspaceId": local_workspace}),
                ("update_agent", {"serverId": dest_id, "agentId": remote_agent, "name": "Must not change"}),
                ("rename_workspace", {"serverId": dest_id, "workspaceId": remote_workspace, "title": "Must not change"}),
            ):
                check_clean(denied(tool, args), *secrets)
            denied("list_agents", {"serverId": dest_id}, workspace=local_workspace)
            denied("list_agents", {"serverId": self_id}, workspace=local_workspace)
            assert payload("list_agents", workspace=local_workspace)["agents"]
            assert cli(destination, "agent", "inspect", remote_agent)["title"] == "Remote workspace"
            cli(local, "host", "disable", dest_id)
            check_clean(denied("list_agents", {"serverId": dest_id}), *secrets)
            cli(local, "host", "enable", dest_id)
            remote_reads()

            def expected(label, status):
                return {**self_only, "hosts": [{
                    "registrationId": dest_id, "serverId": dest_id,
                    "label": label, "status": status,
                }]}

            assert directory() == expected("Build computer", "recently_reachable")
            cli(local, "host", "label", dest_id, "--clear")
            assert directory() == expected(None, "recently_reachable")
            cli(local, "host", "label", dest_id, "Build workstation")
            assert local_host.restart()["serverId"] == self_id
            assert directory() == expected("Build workstation", "recently_reachable")

            cli(local, "host", "status", dest_id)
            assert directory() == expected("Build workstation", "recently_reachable")
            invite = cli(destination, "host", "invite", "--interact")["invitation"]
            paired_again = cli(local, "host", "pair", "--name", "replacement-device", data=invite)
            assert paired_again["device_id"] != paired["device_id"]
            assert paired_again["label"] == "Build workstation"
            assert paired_again["scope"] == "interact"
            secrets += [invite, paired_again["device_id"]]
            remote_reads()
            denied("update_agent", {"serverId": dest_id, "agentId": remote_agent, "name": "Must not change"})
            assert cli(destination, "host", "revoke", paired_again["device_id"])["revoked"]
            check_clean(denied("list_workspaces", {"serverId": dest_id}), *secrets)
            fresh = cli(destination, "host", "invite")["invitation"]
            latest = cli(local, "host", "pair", "--name", "restored-reader", data=fresh)
            assert latest["device_id"] != paired_again["device_id"]
            secrets += [fresh, latest["device_id"]]
            remote_reads()
            assert directory() == expected("Build workstation", "recently_reachable")

            cli(local, "host", "status", dest_id)
            relay.terminate()
            relay.wait(timeout=5)
            # Reading the inventory does not refresh or infer connection state.
            assert directory("2024-11-05") == expected("Build workstation", "recently_reachable")
            cli(local, "host", "status", dest_id, fails=True)
            assert directory() == expected("Build workstation", "recent_attempt_failed")
            assert "disabled" in host_tool["outputSchema"]["properties"]["hosts"]["items"]["properties"]["status"]["enum"]
            cli(local, "host", "disable", dest_id)
            assert directory() == expected("Build workstation", "disabled")
            cli(local, "host", "enable", dest_id)
            with sqlite3.connect(local / "identities/links/registry.db") as db:
                db.execute("UPDATE hosts SET observed_at=0 WHERE id=?", (dest_id,))
            assert directory() == expected("Build workstation", None)
            assert cli(local, "host", "remove", dest_id)["removed"]
            assert directory() == self_only
        finally:
            if relay.poll() is None:
                relay.terminate()
                relay.wait(timeout=5)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-mcp-hosts-") as temp:
        exercise(Path(sys.argv[1]).resolve(), Path(temp))
    print("PASS: MCP host discovery, scoped paired reads, revocation, expiry and removal.")
