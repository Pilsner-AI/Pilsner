#!/usr/bin/env python3
"""Check the checkout/project key relationship on real fixture directory frames."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
from uuid import uuid4

from legacy_worktrees_journey import CREATE, request
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


class DirectoryWire(Wire):
    capture_outbound = {"fetch_agents_response"}


def exercise(binary, root, pins):
    home, repo, other, directory = (root / item for item in ("home", "repo", "other", "directory"))
    for item in (home, repo, other, directory):
        item.mkdir(mode=0o700)
    env = {"HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1", "GIT_TERMINAL_PROMPT": "0"}
    config = home / "config.json"
    config.touch(mode=0o600)
    config.write_text(json.dumps({"listen": "127.0.0.1:0", "providers": {
        "codex": {"command": "/bin/false", "probe": False,
                  "models": [{"id": "fixture-model", "label": "Synthetic model", "isDefault": True}]},
        **{name: {"disabled": True} for name in ("claude", "copilot", "omp", "opencode", "pi")},
    }}), encoding="utf-8")

    def cli(*args):
        return json.loads(subprocess.check_output([binary, "--home", home, "--json", *args],
                          env=env, cwd=root, timeout=40))

    for checkout, remote in ((repo, "https://user:synthetic-secret@github.com/Fixture/App.git"),
                             (other, "git@github.com:fixture/unrelated.git")):
        for args in (("init", "-qb", "main"), ("config", "user.name", "Fixture"),
                     ("config", "user.email", "fixture@example.invalid"),
                     ("commit", "--allow-empty", "-qm", "Fixture"), ("remote", "add", "origin", remote)):
            subprocess.run(["git", *args], env=env, cwd=checkout, check=True, timeout=12)

    with FixtureHost(binary, home, env) as host:
        listen = host.start()["listen"]
        repo_workspace = cli("workspace", "create", repo)
        unrelated_workspace = cli("workspace", "create", other)
        directory_workspace = cli("workspace", "create", directory)
        credential = (home / "runtime/local-credential").read_text().strip()
        capture = []
        with DirectoryWire(listen, credential, "project-checkout", capture) as wire:
            managed = request(wire, CREATE, {"cwd": str(repo), "worktreeSlug": "fixture-worktree"})
            managed_workspace = managed["workspace"]

            def agent(workspace):
                return cli("rpc", "agent.create", json.dumps({
                    "workspaceId": workspace["id"], "provider": "codex", "model": "fixture-model",
                }))["id"]

            checkout_id, unrelated_id, directory_id = (agent(item) for item in
                                                       (managed_workspace, unrelated_workspace, directory_workspace))

            def read(filter=None):
                request_id = uuid4().hex
                wire.send("fetch_agents_request", requestId=request_id, filter=filter or {})
                rows = wire.receive("fetch_agents_response", request_id, timeout=20)["entries"]
                return {item["agent"]["id"]: item["project"] for item in rows}

            rows = read()
            checkout = rows[checkout_id]
            assert checkout["checkout"]["mainRepoRoot"] == str(repo)
            assert checkout["checkout"]["isPaseoOwnedWorktree"] is True
            assert checkout["projectKey"] == "remote:github.com/fixture/app"
            assert checkout["projectKey"] != repo_workspace["projectId"]
            assert rows[unrelated_id]["projectKey"] == "remote:github.com/fixture/unrelated"
            local = rows[directory_id]
            assert local["checkout"]["isPaseoOwnedWorktree"] is False
            assert local["checkout"]["isGit"] is False and local["checkout"]["mainRepoRoot"] is None
            assert local["projectKey"] == directory_workspace["projectId"]
            assert set(read({"projectKeys":[checkout["projectKey"]]})) == {checkout_id}
            assert set(read({"projectKeys":[repo_workspace["projectId"]]})) == {checkout_id}
            assert read({"projectKeys":["remote:github.com/other/unrelated"]}) == {}
        frames = [frame for _, frame in capture]
        assert all("synthetic-secret" not in json.dumps(frame) for frame in frames)
    if pins:
        frame_file = root / "directory-frames.json"
        frame_file.write_text(json.dumps(frames), encoding="utf-8")
        codec = Path(__file__).with_name("project_checkout_codec.mjs")
        subprocess.run(["node", codec, *pins, frame_file], check=True, timeout=120)
    print("PASS: managed and directory checkout projection, scoped project keys and credential filtering")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("--pins", nargs=3, metavar=("JS_DEPS", "RELEASE_PIN", "MAIN_PIN"))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-project-checkout-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.pins)
