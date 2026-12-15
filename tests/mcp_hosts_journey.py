#!/usr/bin/env python3
"""Exercise MCP discovery against a real paired destination on loopback."""

from contextlib import ExitStack
import json
import os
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
    }

    def cli(home, *args, data=None):
        reply = subprocess.run(
            [binary, "--home", home, "--json", *args], input=data, env=env,
            capture_output=True, text=True, timeout=20,
        )
        # Pairing data is supplied via stdin and must never be printed.
        assert reply.returncode == 0, (args, reply.returncode)
        return json.loads(reply.stdout)

    def start(home, **options):
        home.mkdir(mode=0o700)
        (home / "config.json").write_text(json.dumps({"listen": "127.0.0.1:0", **options}))
        return stack.enter_context(FixtureHost(binary, home, env)).start()["serverId"]

    def request(method, params, version="2025-06-18"):
        messages = [
            {"id": 1, "method": "initialize", "params": {
                "protocolVersion": version, "capabilities": {},
                "clientInfo": {"name": "host-directory-fixture", "version": "1"},
            }},
            {"id": 2, "method": method, "params": params},
        ]
        batch = "".join(json.dumps({"jsonrpc": "2.0", **message}) + "\n" for message in messages)
        reply = subprocess.run(
            [mcp, "--home", local, "--cli", binary], env=env, input=batch,
            capture_output=True, text=True, timeout=20,
        )
        assert reply.returncode == 0, reply.stderr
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

    with ExitStack() as stack, subprocess.Popen(
        [relay_bin, "--listen", "127.0.0.1:0"], stderr=subprocess.PIPE, text=True, env=env,
    ) as relay:
        try:
            address = relay.stderr.readline().strip().split()[-1]
            assert address.startswith("127.0.0.1:")
            self_id = start(local)
            self_only = {"self": {"serverId": self_id, "label": "Pilsner"}, "hosts": []}
            tools = request("tools/list", {})["result"]["tools"]
            host_tool, = (tool for tool in tools if tool["name"] == "list_hosts")
            assert host_tool["annotations"]["readOnlyHint"] is True
            assert host_tool["inputSchema"]["additionalProperties"] is False
            rejected = request("tools/call", {"name": "list_hosts", "arguments": {"serverId": self_id}})
            assert rejected["error"]["code"] == -32602
            assert directory() == self_only
            assert not (local / "identities/links").exists()

            dest_id = start(destination, relayUrl="ws://" + address)
            invite = cli(destination, "host", "invite", "--interact")["invitation"]
            paired = cli(local, "host", "pair", "--name", "fixture-device", data=invite)
            assert paired["id"] == dest_id
            expected = {**self_only, "hosts": [{
                "registrationId": dest_id, "serverId": dest_id, "label": None, "status": None,
            }]}
            assert directory() == expected
            relay.terminate()
            relay.wait(timeout=5)
            assert directory("2024-11-05") == expected
            assert directory() == expected
            assert cli(local, "host", "remove", dest_id)["removed"]
            assert directory() == self_only
        finally:
            if relay.poll() is None:
                relay.terminate()
                relay.wait(timeout=5)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-mcp-hosts-") as temp:
        exercise(Path(sys.argv[1]).resolve(), Path(temp))
    print("PASS: MCP host discovery, paired and disconnected inventory, redaction and removal.")
