#!/usr/bin/env python3
"""Qualify the real Rust daemon and CLI index routes in an isolated home."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from cli_deadlines import cli_timeout


repo = Path(__file__).resolve().parents[1]
binary = Path(sys.argv[1]).resolve()
provider = repo / "crates/providers/tests/provider_fixture.py"
node_client = r"""
const fs = require('node:fs');
const {address, token, frames} = JSON.parse(fs.readFileSync(0, 'utf8'));
const ws = new WebSocket('ws://' + address + '/ws');
const timer = setTimeout(() => {
  console.error("Index replies timed out:", ws.readyState, out.length, "of", frames.length);
  process.exit(2);
}, 7000);
const out = [];
ws.onopen = () => ws.send(JSON.stringify({
  type:'hello', clientId:'fixture-index', clientType:'browser', protocolVersion:1,
  auth:{kind:'localCredential',token},
}));
ws.onerror = ({error}) => {
  console.error("Index connection failed:", error?.message, ws.readyState, out.length);
  process.exit(3);
};
ws.onclose = ({code, wasClean}) => {
  clearTimeout(timer);
  if (out.length !== frames.length || !wasClean || code !== 1000) {
    console.error("Unexpected index socket close:", code, wasClean, out.length);
    process.exit(4);
  }
  console.log(JSON.stringify(out));
};
ws.onmessage = ({data}) => {
  const message = JSON.parse(data);
  if (message.message?.payload?.status === 'server_info') {
    for (const inner of frames) ws.send(JSON.stringify({type:'session',message:inner}));
    return;
  }
  out.push(message);
  if (out.length === frames.length) {
    ws.close(1000);
  }
};
"""


def until(read, accepted):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        result = read()
        if accepted(result):
            return result
        time.sleep(0.06)
    raise AssertionError(result)


with tempfile.TemporaryDirectory(prefix="pilsner-index-") as directory:
    root = Path(directory)
    checkout = root / "repo"
    checkout.mkdir()
    home = root / "local-daemon-data"
    home.mkdir(mode=0o700)
    (home / "exclude-me.txt").write_text("privateexclusionmarker\n")
    if os.name == "posix":
        (checkout / "private-link").symlink_to(home, target_is_directory=True)
    (checkout / "Orchard notes").mkdir()
    (checkout / "Orchard notes" / "orchard.txt").write_text("autumnsignal orchard note\n")
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"codex": {"command": sys.executable, "args": [str(provider), "codex"]}},
    }))
    env = {key: val for key, val in os.environ.items() if key in {"PATH", "SYSTEMROOT", "TMPDIR", "LANG"}}
    env["GIT_CONFIG_NOSYSTEM"] = "1"
    env["GIT_CONFIG_GLOBAL"] = os.devnull
    subprocess.run(["git", "init", "-q", "-b", "main", checkout], env=env, check=True)

    def cli(*args, fail=False):
        result = subprocess.run([binary, "--home", home, "--json", *args], env=env,
                                capture_output=True, text=True, timeout=cli_timeout(args, 20))
        if fail:
            assert result.returncode != 0, (args, result.stdout)
            return result.stderr
        assert result.returncode == 0, (args, result.stderr)
        return json.loads(result.stdout)

    def index(kind, workspace, query="", limit=20, fail=False):
        return cli("rpc", f"index.{kind}", json.dumps({
            "workspaceId": workspace, "query": query, "limit": limit,
        }), fail=fail)

    started = False
    try:
        cli("daemon", "start")
        started = True
        endpoint = json.loads((home / "runtime/endpoint.json").read_text())
        assert "overlaps private host state" in cli("workspace", "create", root, fail=True)
        first = cli("--key", "ws-first", "workspace", "create", checkout)["id"]
        second = cli("--key", "ws-second", "workspace", "create", checkout)["id"]
        assert first != second
        assert index("search", first, "autumnsignal")[0]["path"] == "Orchard notes/orchard.txt"
        assert cli("search", first, "autumnsignal", "--limit", "1")[0]["path"] == "Orchard notes/orchard.txt"
        assert cli("search", first, "orchard", "--scope", "paths")
        assert index("quick_open", second, "orchard")[0]["path"].startswith("Orchard notes")
        assert not index("search", first, "privateexclusionmarker")
        assert not index("quick_open", first, "exclude-me")
        assert index("git", first)["isRepository"]

        def socket_requests(*frames):
            payload = json.dumps({
                "address": endpoint["listen"],
                "token": (home / "runtime/local-credential").read_text(),
                "frames": frames,
            })
            result = subprocess.run(["node", "-e", node_client], input=payload, env=env,
                                    capture_output=True, text=True, timeout=10)
            assert result.returncode == 0, (result.returncode, result.stderr)
            return json.loads(result.stdout)

        replies = socket_requests(
            {"type": "directory_suggestions_request", "requestId": "d", "cwd": str(checkout),
             "query": "Orchard", "includeDirectories": True, "includeFiles": False},
            {"type": "pilsner.index.search.request", "requestId": "s", "workspaceId": first,
             "query": "autumnsignal", "limit": 4},
        )
        assert replies[0]["type"] == "session"
        assert replies[0]["message"]["type"] == "directory_suggestions_response"
        assert replies[0]["message"]["payload"]["directories"] == ["Orchard notes"]
        assert replies[1]["message"]["type"] == "pilsner.index.search.response"
        assert replies[1]["message"]["payload"]["result"][0]["path"].endswith("orchard.txt")

        agent = cli("run", "--workspace", first, "firstconversationmarker")["id"]
        assert any(row["conversationId"] == agent for row in index("conversations", first, "firstconversationmarker"))
        assert not index("conversations", second, "firstconversationmarker")
        assert not cli("search", second, "firstconversationmarker", "--scope", "conversations")
        cli("send", agent, "secondconversationmarker")
        cli("wait", agent)
        assert any(row["conversationId"] == agent for row in index("conversations", first, "secondconversationmarker"))
        cli("agent", "archive", agent)
        assert not index("conversations", first, "firstconversationmarker")

        (checkout / "Orchard notes" / "orchard.txt").write_text("freshcontentsmarker\n")
        until(lambda: index("search", second, "freshcontentsmarker"), bool)
        cli("workspace", "archive", first)
        assert "archived" in index("search", first, "freshcontentsmarker", fail=True)
        assert index("search", second, "freshcontentsmarker")
        cli("workspace", "restore", first)
        assert index("search", first, "freshcontentsmarker")
        print("PASS: browser suggestions, file/Git index, shared-root workspace isolation, live/on-demand refresh, archive and restore")
    finally:
        if started:
            cli("daemon", "stop")
            until(lambda: (home / "runtime/endpoint.json").exists(), lambda exists: not exists)
