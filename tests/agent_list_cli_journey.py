#!/usr/bin/env python3
"""Exercise the agent directory CLI without running provider executables or reading histories."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost

SSH_PEER = r"""
import json
import os
import sys

def send(value):
    data = json.dumps(value).encode()
    sys.stdout.buffer.write(len(data).to_bytes(4, "big") + data)
    sys.stdout.buffer.flush()

def frame(kind, **payload):
    send({"type": "session", "message": {"type": kind, "payload": payload}})

send({"type": "pilsner.ssh.ready", "version": 1, "serverInfo": {
    "status": "server_info", "serverId": "fixture", "features": {"backgroundWorkspaces": True},
}})
behavior = os.environ["LIST_FIXTURE_BEHAVIOR"]
while raw := sys.stdin.buffer.read(4):
    assert len(raw) == 4
    msg = json.loads(sys.stdin.buffer.read(int.from_bytes(raw, "big")))
    assert msg["type"] == "session"
    query = msg["message"]
    assert query.pop("type") == "fetch_agents_request"
    request_id = query.pop("requestId")
    with open(os.environ["LIST_FIXTURE_QUERIES"], "a") as log:
        print(json.dumps(query), file=log)

    if behavior == "denied":
        frame("rpc_error", requestId=request_id, error="Agent directory not authorized")
        continue

    continued = "cursor" in query["page"]
    new_id = "1234567-new" if not continued else "2345678-old"
    date = "2026-09-01T02:00:00Z" if not continued else "2026-08-01T12:00:00.000Z"
    agent = {
        "id": new_id, "title": "Fixture", "status": "idle" if not continued else "running",
        "createdAt": date, "updatedAt": "2026-10-09T00:00:00.000Z",
        "cwd": "/fixture", "provider": "codex", "model": " \ufeffDeFaUlT\t ",
        "runtimeInfo": {"model": " \ufeffruntime-model\t "} if continued else {},
        "effectiveThinkingOptionId": "high" if continued else None,
        "waitingOn": 0, "backgroundWork": {"count": 1, "runningCount": 1},
    }
    cursor = "next-page" if not continued or behavior == "repeat" else None
    frame("fetch_agents_response", requestId="unrelated", entries=[], pageInfo={"nextCursor": None})
    frame("fetch_agents_response", requestId=request_id, entries=[{"agent": agent}],
          pageInfo={"nextCursor": cursor})
"""


def exercise(binary, root):
    home = root / "home"
    home.mkdir(mode=0o700)
    directory = root / "workspace"
    child = directory / "child"
    sibling = root / "workspace-extra"
    hidden_directory = root / "hidden"
    for path in (directory, child, sibling, hidden_directory):
        path.mkdir()
    fake_provider = root / "never-run"
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"codex": {"command": str(fake_provider), "probe": True}},
    }), encoding="utf-8")
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    def call(*args, child_env=None, fail=False):
        result = subprocess.run([binary, "--home", home, *args], cwd=directory,
                                env=env if child_env is None else child_env,
                                capture_output=True, text=True, timeout=45)
        if fail:
            assert result.returncode != 0 and not result.stdout, (args, result)
            assert str(fake_provider) not in result.stderr, (args, result.stderr)
            return result.stderr
        assert result.returncode == 0 and not result.stderr, (args, result)
        return result.stdout

    def structured(*args, **kwargs):
        return json.loads(call(*args, "--json", **kwargs))

    def ids(rows):
        return {row["id"] for row in rows}

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        assert structured("agent", "ls") == []
        assert call("ls").strip() == "No results"
        assert call("ls", "-q") == ""

        def workspace(path, name, *flags):
            return structured("workspace", "create", str(path), "--name", name, *flags)["id"]

        work = workspace(directory, "Work")
        same = workspace(directory, "Same directory")
        nested = workspace(child, "Child")
        elsewhere = workspace(sibling, "Sibling")
        hidden = workspace(hidden_directory, "Hidden", "--background")
        assert work != same

        def make(workspace_id, title, **fields):
            item = {"workspaceId": workspace_id, "provider": "codex", "title": title, **fields}
            return structured("rpc", "agent.create", json.dumps(item))["id"]

        alpha = make(work, "Alpha", model="fixture-model", thinkingOptionId="high",
                     labels={"team": "v=1,rc", "surface": "workspace"})
        beta = make(same, "Beta", model="default", labels={"team": "v=1,rc"})
        inside = make(nested, "Nested")
        outside = make(elsewhere, "Sibling")
        archived = make(work, "Archive me")
        background = make(work, "Background agent", background=True)
        workspace_background = make(hidden, "Background workspace")
        sleeping = make(work, "Normal work")
        assert structured("agent", "archive", archived)["archived"] is True

        standard = {alpha, beta, inside, outside, sleeping}
        assert ids(structured("agent", "ls")) == ids(structured("ls", "-g")) == standard
        assert ids(structured("ls", "--background")) == standard | {background, workspace_background}
        assert ids(structured("ls", "-ag")) == standard | {archived, background, workspace_background}
        assert ids(structured("ls", "--cwd", "./")) == {alpha, beta, inside, sleeping}
        assert ids(structured("ls", "-a", "--cwd", str(directory))) == {
            alpha, beta, inside, archived, background, sleeping,
        }
        assert ids(structured("agent", "ls", "--label", "team=v=1,rc", "--label", "surface=workspace")) == {alpha}
        assert ids(structured("agent", "ls", "--thinking", " high ")) == {alpha}
        assert structured("agent", "ls", "--label", "team=") == []
        assert "INVALID_LABEL" in call("ls", "--label", "bad", "--json", fail=True)
        assert "INVALID_THINKING_OPTION" in call("ls", "--thinking", "   ", "--json", fail=True)
        call("ls", "--global", "--cwd", str(directory), fail=True)

        row = next(row for row in structured("ls") if row["id"] == alpha)
        assert row["name"] == "Alpha" and row["provider"] == "codex/fixture-model"
        assert row["shortId"] == alpha[:7] and row["workspaceId"] == work
        assert row["thinking"] == "high" and row["labels"]["team"] == "v=1,rc"
        assert row["updatedAt"] and row["createdAt"] and row["created"] == "just now"
        assert row["archivedAt"] is None and row["cwd"] == "~/workspace", row
        assert next(row for row in structured("ls") if row["id"] == beta)["provider"] == "codex"
        assert len(call("ls", "--quiet", "--json").splitlines()) == len(standard)
        assert "THINKING" in call("agent", "ls", "--no-color")
        assert "AGENT ID" not in call("ls", "--no-headers")
        assert "BACKGROUND" in call("ls", "-a")
        assert "BACKGROUND" not in call("ls")
        assert json.loads(call("ls", "-o", "yaml").split("\n", 1)[1])[0]["id"]

        inherited = {**env, "PILSNER_AGENT_ID": alpha, "PILSNER_WORKSPACE_ID": work,
                     "PILSNER_AGENT_SERVER_ID": endpoint["serverId"]}
        assert ids(structured("ls", child_env=inherited)) == {alpha, sleeping}
        assert ids(structured("ls", "-a", child_env=inherited)) == {alpha, sleeping, archived, background}
        assert ids(structured("ls", child_env={**env, "PILSNER_AGENT_ID": beta})) == {beta}
        assert ids(structured("ls", child_env={**env, "PILSNER_WORKSPACE_ID": same})) == {beta}
        call("ls", "-g", child_env=inherited, fail=True)
        call("ls", child_env={**inherited, "PILSNER_WORKSPACE_ID": same}, fail=True)
        call("ls", child_env={**inherited, "PILSNER_AGENT_SERVER_ID": "other-host"}, fail=True)

        raw = structured("agent", "list")
        assert ids(raw) == standard | {background, workspace_background}, raw
        assert all("title" in item and "shortId" not in item for item in raw)
        assert next(item for item in raw if item["id"] == beta)["model"] == "default"
        assert raw == structured("list")
        archived_raw = structured("agent", "list", "--archived")
        assert ids(archived_raw) == {archived}
        assert archived_raw == structured("agent", "ls", "--archived")
        assert archived_raw == structured("ls", "--archived")
        call("ls", "--archived", "--label", "team=some", fail=True)

    fake_ssh = root / "fixture-ssh"
    fake_ssh.write_text(f"#!{sys.executable}\n{SSH_PEER}", encoding="utf-8")
    fake_ssh.chmod(0o700)
    log = root / "queries.jsonl"
    peer_env = {**env, "PILSNER_SSH_EXECUTABLE": str(fake_ssh), "LIST_FIXTURE_QUERIES": str(log)}

    def peer(mode, **kwargs):
        return call("--host", "ssh://agent-directory-fixture", "agent", "ls", "-g", "--json",
                    child_env={**peer_env, "LIST_FIXTURE_BEHAVIOR": mode}, **kwargs)

    result = json.loads(peer("pages"))
    assert [row["id"] for row in result] == ["2345678-old", "1234567-new"]
    assert result[0]["provider"] == "codex/runtime-model" and result[0]["thinking"] == "high"
    assert result[1]["provider"] == "codex"
    assert result[0]["waitingOn"] == 0 and result[0]["backgroundWork"]["count"] == 1
    requests = [json.loads(line) for line in log.read_text().splitlines()]
    assert requests == [
        {"page": {"limit": 200}, "sort": [{"direction": "desc", "key": "created_at"}]},
        {"page": {"limit": 200, "cursor": "next-page"}, "sort": [{"direction": "desc", "key": "created_at"}]},
    ], requests
    assert "repeated an agent cursor" in peer("repeat", fail=True)
    assert "not authorized" in peer("denied", fail=True)
    print("PASS: agent listing, archived and background filters, launch scope, raw compatibility, paging and output")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-agent-list-cli-") as tmp:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(tmp))
