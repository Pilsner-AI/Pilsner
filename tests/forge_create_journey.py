#!/usr/bin/env python3
"""Exercise pull request creation through a disposable loopback host."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from uuid import uuid4

from forge_read_journey import PRIVATE, REPO
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


REQUEST = "checkout_pr_create_request"
RESPONSE = "checkout_pr_create_response"
WEB = "https://github.com/" + REPO + "/pull/"
EXPLICIT = {"baseRef": "release/next", "title": "Fixture title", "body": "First line\nSecond line"}

GH = r"""
import json
import os
from pathlib import Path
import sys
from urllib.parse import unquote

project = "fixture/demo"
endpoint = "repos/" + project
identity = {"id": 42, "full_name": project}
state = json.loads(Path(os.environ["CREATE_FIXTURE_STATE"]).read_text())
argv = sys.argv[1:]
assert argv[:4] == ["api", "--hostname", "github.com", "--method"], argv
assert os.environ["GH_PROMPT_DISABLED"] == "1"
assert os.environ["GIT_TERMINAL_PROMPT"] == "0"
assert "GH_TOKEN" not in os.environ and "GITHUB_TOKEN" not in os.environ
body = json.load(sys.stdin) if argv[4] == "POST" else None
with open(os.environ["CREATE_FIXTURE_GH_AUDIT"], "a", encoding="utf-8") as audit:
    audit.write(json.dumps({"argv": argv, "body": body}) + "\n")

def emit(value):
    print(json.dumps(value))

method = argv[4]
if method == "GET" and argv[5:] == [endpoint]:
    emit({**identity, "default_branch": "main"})
elif method == "GET" and len(argv) == 6 and argv[5].startswith(endpoint + "/branches/"):
    encoded = argv[5].removeprefix(endpoint + "/branches/")
    assert "/" not in encoded, argv
    branch = unquote(encoded)
    sha = state["branches"].get(branch)
    if sha is None:
        print("forge-fixture-private-marker", file=sys.stderr)
        sys.exit(1)
    emit({"name": branch, "commit": {"sha": sha}})
elif method == "POST":
    assert argv[5:] == ["--input", "-", endpoint + "/pulls"], argv
    assert set(body) == {"head", "base", "title", "body"}, body
    assert body["head"] == state["head"], body
    number = state["number"]
    url = "https://github.com/" + project + "/pull/" + str(number)
    if state.get("mode") == "unsafe":
        url = "https://user:forge-fixture-private-marker@github.com/" + project + "/pull/" + str(number)
    if state.get("mode") == "malformed":
        print("forge-fixture-private-marker")
    else:
        def reference(name):
            return {"ref": name, "sha": state["branches"][name], "repo": identity}
        emit({"number": number, "html_url": url, "state": "open",
              "head": reference(body["head"]), "base": reference(body["base"])})
else:
    raise AssertionError(argv)
"""

GIT = r"""
import json
import os
import sys

args = sys.argv[1:]
with open(os.environ["CREATE_FIXTURE_GIT_AUDIT"], "a", encoding="utf-8") as audit:
    audit.write(json.dumps(args) + "\n")
# Fixture origin has no real counterpart. Only the synthetic gh may model a remote.
assert not {"push", "fetch", "ls-remote"}.intersection(args), args
git = os.environ["CREATE_FIXTURE_REAL_GIT"]
os.execv(git, [git, *args])
"""


def write_tool(path, body):
    path.write_text("#!/usr/bin/python3\n" + body, encoding="utf-8")
    path.chmod(0o700)


def request(wire, cwd, *, request_id=None, expected=None, codes=(), **fields):
    request_id = request_id or str(uuid4())
    wire.send(REQUEST, cwd=str(cwd), requestId=request_id, **fields)
    payload = wire.receive(RESPONSE, request_id, timeout=15)
    assert payload["requestId"] == request_id and payload["cwd"] == str(cwd), payload
    assert PRIVATE not in json.dumps(payload), "Create response included private forge data"
    if expected is not None:
        assert payload == {"cwd": str(cwd), "requestId": request_id, "url": WEB + str(expected),
                           "number": expected, "error": None}, payload
    else:
        assert payload["number"] is None and payload["url"] is None, payload
        assert payload["error"]["code"] in codes and payload["error"]["message"], payload
    return payload


def exercise(binary, root, sdk):
    home, repo, outside, tools = (root / name for name in ("home", "checkout", "unregistered", "bin"))
    for directory in (home, repo, outside, tools):
        directory.mkdir(mode=0o700)
    git_path = shutil.which("git", path=os.defpath)
    assert git_path and Path(git_path).is_absolute()
    gh, git_wrapper = tools / "fixture-gh", tools / "git"
    write_tool(gh, GH)
    write_tool(git_wrapper, GIT)
    gh_audit, git_audit, state = (root / name for name in ("gh.jsonl", "git.jsonl", "state.json"))
    tool_env = {
        "CREATE_FIXTURE_GH_AUDIT": str(gh_audit), "CREATE_FIXTURE_GIT_AUDIT": str(git_audit),
        "CREATE_FIXTURE_REAL_GIT": git_path, "CREATE_FIXTURE_STATE": str(state),
        "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
    }
    env = {**tool_env, "HOME": str(root), "TMPDIR": str(root), "PATH": str(tools) + os.pathsep + os.defpath,
           "LANG": "C.UTF-8", "GH_TOKEN": PRIVATE, "GITHUB_TOKEN": PRIVATE}

    def git(*args):
        return subprocess.check_output([git_path, "-c", "commit.gpgsign=false", *args], cwd=repo,
                                       env=env, timeout=15, text=True).strip()

    def commit(subject):
        git("commit", "--allow-empty", "-qm", subject)
        return git("rev-parse", "--verify", "HEAD")

    git("init", "-q", "-b", "main")
    git("config", "user.name", "Fixture")
    git("config", "user.email", "fixture@example.invalid")
    base = commit("Base")
    git("switch", "-qc", "release/next")
    release = commit("Release")
    git("switch", "-qc", "topic/default", "main")
    first_head = commit("First topic")
    git("remote", "add", "origin", f"https://github.com/{REPO}.git")

    config = home / "config.json"
    config.touch(mode=0o600)

    def write_config(*, workspace=None, network=True, writes=None):
        forge = {"allowNetwork": network, "gh": str(gh), "git": str(git_wrapper), "env": tool_env}
        if writes is not None:
            forge["allowWrites"] = writes
        content = {
            "listen": "127.0.0.1:0",
            "providers": {name: {"disabled": True, "probe": False}
                          for name in ("claude", "codex", "copilot", "opencode", "pi", "omp")},
            "forge": forge,
        }
        if workspace is not None:
            content["trustedWorkspaces"] = [workspace]
        config.write_text(json.dumps(content), encoding="utf-8")

    def remote(branch, sha, number, mode=None):
        branches = {"main": base, "release/next": release}
        if sha is not None:
            branches[branch] = sha
        state.write_text(json.dumps({"head": branch, "branches": branches, "number": number, "mode": mode}),
                         encoding="utf-8")

    def records(path):
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def mutations():
        return [event["body"] for event in records(gh_audit) if event["argv"][4] == "POST"]

    def connect(endpoint):
        credential = (home / "runtime/local-credential").read_text().strip()
        return Wire(endpoint["listen"], credential, "forge-create-fixture")

    not_allowed = ("NOT_ALLOWED",)
    rejected = ("NOT_ALLOWED", "UNKNOWN", "NOT_GIT_REPO")
    malformed = ("UNKNOWN",)
    remote("topic/default", first_head, 19)
    write_config(writes=True)
    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        created = subprocess.run([binary, "--home", home, "--json", "workspace", "create", repo],
                                 cwd=repo, env=env, capture_output=True, check=True, timeout=60)
        workspace = json.loads(created.stdout)["id"]
        with connect(endpoint) as wire:
            request(wire, repo, codes=not_allowed)
        assert not records(gh_audit), "Untrusted workspace reached the forge"

        for flags in ({}, {"network": False}):
            write_config(workspace=workspace, **flags)
            with connect(host.restart()) as wire:
                request(wire, repo, codes=not_allowed)
            assert not records(gh_audit), "Forge opt-out reached the forge"

        write_config(workspace=workspace, writes=True)
        with connect(host.restart()) as wire:
            request(wire, outside, codes=not_allowed)
            assert not records(gh_audit), "Unregistered checkout reached the forge"

            for sha in (None, "f" * 40):
                remote("topic/default", sha, 19)
                request(wire, repo, codes=rejected)
                assert not mutations(), "Missing or mismatched remote HEAD triggered creation"

            remote("topic/default", first_head, 19)
            default_id = str(uuid4())
            request(wire, repo, request_id=default_id, expected=19)
            assert mutations() == [{"head": "topic/default", "base": "main",
                                    "title": "topic/default", "body": ""}], mutations()

            git("switch", "-qc", "topic/explicit", "main")
            explicit_head = commit("Explicit topic")
            remote("topic/explicit", explicit_head, 20)
            explicit_id = str(uuid4())
            saved = request(wire, repo, request_id=explicit_id, expected=20, **EXPLICIT)
            assert mutations()[-1] == {"head": "topic/explicit", "base": "release/next",
                                       "title": EXPLICIT["title"], "body": EXPLICIT["body"]}, mutations()
            assert len(mutations()) == 2, mutations()

            for mode in ("unsafe", "malformed"):
                branch = "topic/" + mode
                git("switch", "-qc", branch, "main")
                sha = commit("Malformed provider response")
                remote(branch, sha, 21, mode=mode)
                invalid_id = str(uuid4())
                seen = len(mutations())
                failure = request(wire, repo, request_id=invalid_id, codes=malformed)
                assert request(wire, repo, request_id=invalid_id, codes=malformed) == failure
                assert len(mutations()) == seen + 1, "Ambiguous provider reply was retried"

        git("switch", "-qc", "topic/after-restart", "main")
        renewed_head = commit("New checkout HEAD")
        remote("topic/after-restart", renewed_head, 22)
        seen = len(mutations())
        endpoint = host.restart()
        with connect(endpoint) as wire:
            request(wire, repo, request_id=default_id, expected=19)
            assert request(wire, repo, request_id=explicit_id, expected=20, **EXPLICIT) == saved
            request(wire, repo, request_id=explicit_id, codes=rejected,
                    **{**EXPLICIT, "baseRef": "main"})
            assert len(mutations()) == seen, "Replay or altered intent mutated the new branch"

        if sdk:
            node = shutil.which("node")
            assert node, "Pinned SDK verification requires Node"
            credential = (home / "runtime/local-credential").read_text().strip()
            subprocess.run([node, Path(__file__).with_name("forge_create_codec.mjs"), *sdk,
                            endpoint["listen"], repo, explicit_id, json.dumps(EXPLICIT), json.dumps(saved)],
                           env={**env, "FORGE_FIXTURE_CREDENTIAL": credential}, check=True, timeout=180)
            assert len(mutations()) == seen, "Pinned SDK replay started another create"

    assert not any({"push", "fetch", "ls-remote"}.intersection(args) for args in records(git_audit))
    assert PRIVATE not in host.log.read_text(), "Daemon logs exposed private forge data"
    print("PASS: create gating, pushed HEAD binding, explicit/default payloads, safe results and replay")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", type=Path, nargs=3, metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-forge-create-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
