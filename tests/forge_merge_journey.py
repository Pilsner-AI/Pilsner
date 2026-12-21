#!/usr/bin/env python3
"""Exercise the three pinned forge write routes on a disposable loopback host."""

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


MERGE = ("checkout_pr_merge_request", {"mergeMethod": "squash"})
ENABLE = ("checkout.forge.set_auto_merge.request", {"enabled": True, "mergeMethod": "rebase"})
DISABLE = ("checkout.github.set_auto_merge.request", {"enabled": False})
ROUTES = (MERGE, ENABLE, DISABLE)
REST = "repos/" + REPO + "/pulls"

GH = r'''
import json
import os
from pathlib import Path
import sys
from urllib.parse import parse_qs, urlsplit

REPO = "fixture/demo"
REST = "repos/" + REPO + "/pulls"
args = sys.argv[1:]
assert os.environ["GH_PROMPT_DISABLED"] == "1"
assert os.environ["GIT_TERMINAL_PROMPT"] == "0"
assert "GH_TOKEN" not in os.environ and "GITHUB_TOKEN" not in os.environ
state = json.loads(Path(os.environ["FORGE_FIXTURE_STATE"]).read_text())
assert args[:4] == ["api", "--hostname", "github.com", "--method"], args
method = args[4]
body = json.load(sys.stdin) if method in ("PUT", "POST") else None
with open(os.environ["FORGE_FIXTURE_AUDIT"], "a", encoding="utf-8") as out:
    out.write(json.dumps({"argv": args, "body": body}) + "\n")

def emit(value):
    print(json.dumps(value))

pr = state["pr"]
endpoint = REST + "/" + str(pr["number"])
if method == "GET":
    assert len(args) == 6, args
    parsed = urlsplit(args[5])
    if parsed.path == REST:
        assert parse_qs(parsed.query).get("state") == ["open"], args
        emit([pr])
    else:
        assert args[5] == endpoint, args
        emit({**pr, **state.get("detail", {})})
elif method == "PUT":
    assert args[5:] == ["--input", "-", endpoint + "/merge"], args
    assert body["sha"] == pr["head"]["sha"] and body["merge_method"] in ("merge", "squash", "rebase"), body
    if state.get("mode") == "failed":
        emit({"merged": False, "message": "forge-fixture-private-marker"})
    else:
        emit({"merged": True, "sha": "1" * 40})
elif method == "POST":
    assert args[5:] == ["--input", "-", "graphql"], args
    operation, = [key for key in ("enablePullRequestAutoMerge", "disablePullRequestAutoMerge")
                  if key in body["query"]]
    inputs = body["variables"]["input"]
    assert inputs["pullRequestId"] == pr["node_id"], body
    if operation == "enablePullRequestAutoMerge":
        assert inputs["expectedHeadOid"] == pr["head"]["sha"], body
        assert inputs["mergeMethod"] in ("MERGE", "SQUASH", "REBASE"), body
    else:
        assert inputs == {"pullRequestId": pr["node_id"]}, body
    if state.get("mode") == "unknown":
        print("forge-fixture-private-marker")
    else:
        emit({"data": {operation: {"pullRequest": {"id": pr["node_id"]}}}})
else:
    raise AssertionError(args)
'''


def write_gh(path):
    path.write_text("#!/usr/bin/python3\n" + GH, encoding="utf-8")
    path.chmod(0o700)


def send(wire, route, cwd, request_id, **overrides):
    kind, fields = route
    wire.send(kind, cwd=str(cwd), requestId=request_id, **{**fields, **overrides})


def receive(wire, route, cwd, request_id, *, error=None):
    kind, fields = route
    payload = wire.receive(kind.removesuffix("request") + "response", request_id, timeout=12)
    assert PRIVATE not in json.dumps(payload), "Forge response exposed private fixture data"
    assert payload["cwd"] == str(cwd), payload
    assert type(payload["success"]) is bool, payload
    if "enabled" in fields and payload["success"]:
        assert payload["enabled"] is fields["enabled"], payload
    if payload["success"]:
        assert error is None or None in error, payload
        assert payload["error"] is None, payload
    else:
        assert error is not None and payload["error"]["code"] in error, payload
    return payload


def request(wire, route, cwd, *, request_id=None, error=None, **overrides):
    request_id = request_id or str(uuid4())
    send(wire, route, cwd, request_id, **overrides)
    return receive(wire, route, cwd, request_id, error=error)


def exercise(binary, root, sdk=None):
    home, repo, outside = (root / name for name in ("home", "workspace", "unregistered"))
    for directory in (home, repo, outside):
        directory.mkdir(mode=0o700)
    gh, audit, state = (root / name for name in ("fixture-gh", "audit.jsonl", "state.json"))
    write_gh(gh)
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
           "GH_TOKEN": PRIVATE, "GITHUB_TOKEN": PRIVATE}
    git = shutil.which("git", path=os.defpath)
    assert git and Path(git).is_absolute()

    def git_run(cwd, *args):
        return subprocess.run([git, *args], cwd=cwd, env=env, capture_output=True,
                              check=True, timeout=15, text=True).stdout.strip()

    def commit(cwd):
        git_run(cwd, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                "commit", "--allow-empty", "-qm", "Fixture")
        return git_run(cwd, "rev-parse", "HEAD")

    for directory in (repo, outside):
        git_run(directory, "init", "-q", "-b", "topic")
        commit(directory)
        git_run(directory, "remote", "add", "origin", f"https://github.com/{REPO}.git")
    head = git_run(repo, "rev-parse", "HEAD")
    config = home / "config.json"
    config.touch(mode=0o600)

    def write_config(*, workspace_id=None, writes=None, network=True):
        forge = {"allowNetwork": network, "gh": str(gh), "git": git,
                 "env": {"FORGE_FIXTURE_AUDIT": str(audit), "FORGE_FIXTURE_STATE": str(state)}}
        if writes is not None:
            forge["allowWrites"] = writes
        full = {
            "listen": "127.0.0.1:0",
            "providers": {provider: {"disabled": True}
                          for provider in ("claude", "codex", "copilot", "opencode", "pi", "omp")},
            "forge": forge,
        }
        if workspace_id:
            full["trustedWorkspaces"] = [workspace_id]
        config.write_text(json.dumps(full), encoding="utf-8")

    def remote(*, branch="topic", sha=head, number=9, detail=None, mode=None):
        state.write_text(json.dumps({
            "pr": {
                "number": number, "node_id": "PR_kwDOFixture" + str(number), "state": "open",
                "head": {"ref": branch, "sha": sha},
                "base": {"ref": "main", "repo": {"id": 42, "full_name": REPO}},
            },
            "detail": detail or {},
            "mode": mode,
        }), encoding="utf-8")

    def calls():
        return [json.loads(line) for line in audit.read_text().splitlines()] if audit.exists() else []

    def mutations():
        return [call for call in calls() if call["argv"][4] in ("PUT", "POST")]

    def connect(endpoint, client_id="forge-merge-fixture"):
        credential = (home / "runtime/local-credential").read_text().strip()
        return Wire(endpoint["listen"], credential, client_id)

    not_allowed = ("NOT_ALLOWED",)
    unknown = ("UNKNOWN",)
    rejected = (*not_allowed, *unknown)
    saved = {}
    remote()
    write_config(writes=True)
    with FixtureHost(binary, home, env) as host:
        with connect(host.start()) as wire:
            created = subprocess.run([binary, "--home", home, "--json", "workspace", "create", repo],
                                     cwd=repo, env=env, capture_output=True, check=True, timeout=60)
            workspace_id = json.loads(created.stdout)["id"]
            for route in ROUTES:
                request(wire, route, repo, error=not_allowed)
        assert not calls(), "Untrusted workspace started a forge tool"

        for config_flags in ({}, {"network": False}):
            write_config(workspace_id=workspace_id, **config_flags)
            with connect(host.restart()) as wire:
                for route in ROUTES:
                    request(wire, route, repo, error=not_allowed)
            assert not calls(), "Forge opt-out started a forge tool"

        write_config(workspace_id=workspace_id, writes=True)
        endpoint = host.restart()
        with connect(endpoint) as wire:
            for route in ROUTES:
                request(wire, route, outside, error=not_allowed)
            for route, fields in (
                (MERGE, {"mergeMethod": "octopus"}),
                (ENABLE, {"enabled": "true"}),
                (ENABLE, {"mergeMethod": "octopus"}),
                ((ENABLE[0], {"enabled": True}), {}),
            ):
                request(wire, route, repo, error=rejected, **fields)
            assert not calls(), "Invalid input reached the synthetic forge"

            # Matching only the branch, or only the SHA, must not select a PR.
            for overrides in ({"sha": "f" * 40}, {"branch": "elsewhere"},
                              {"detail": {"head": {"ref": "topic", "sha": "f" * 40}}}):
                remote(**overrides)
                for route in ROUTES:
                    request(wire, route, repo, error=rejected)
                assert not mutations(), (overrides, mutations())
            remote()

            for route in ROUTES:
                request_id = str(uuid4())
                seen = len(mutations())
                # A second session must not race the first request past the journal.
                with connect(endpoint, "forge-merge-duplicate") as duplicate:
                    send(wire, route, repo, request_id)
                    send(duplicate, route, repo, request_id)
                    replies = [receive(client, route, repo, request_id, error=(None, *unknown))
                               for client in (wire, duplicate)]
                    assert any(reply["success"] for reply in replies), replies
                payload = request(wire, route, repo, request_id=request_id)
                assert all(reply == payload for reply in replies if reply["success"]), replies
                assert len(mutations()) == seen + 1, mutations()
                saved[request_id] = (route, payload, None)

            merge, enable, disable = mutations()
            assert merge["argv"][-1] == REST + "/9/merge", merge
            assert merge["body"] == {"sha": head, "merge_method": "squash"}, merge
            assert enable["body"]["variables"]["input"] == {
                "pullRequestId": "PR_kwDOFixture9", "expectedHeadOid": head, "mergeMethod": "REBASE",
            }, enable
            assert disable["body"]["variables"]["input"] == {"pullRequestId": "PR_kwDOFixture9"}, disable
            for route, mode in ((MERGE, "failed"), (ENABLE, "unknown")):
                remote(mode=mode)
                request_id = str(uuid4())
                seen = len(mutations())
                payload = request(wire, route, repo, request_id=request_id, error=unknown)
                assert len(mutations()) == seen + 1, mutations()
                saved[request_id] = (route, payload, unknown)

        if sdk:
            remote()
            before = len(mutations())
            node = shutil.which("node")
            assert node, "Pinned SDK verification requires Node"
            credential = (home / "runtime/local-credential").read_text().strip()
            subprocess.run([node, Path(__file__).with_name("forge_merge_codec.mjs"), *sdk,
                            endpoint["listen"], repo], env={**env, "FORGE_FIXTURE_CREDENTIAL": credential},
                           check=True, timeout=180)
            assert len(mutations()) == before + len(ROUTES) * 2, mutations()

        # The logical target can change without changing the cwd or the request fields.
        git_run(repo, "switch", "-qc", "next-topic")
        new_head = commit(repo)
        remote(branch="next-topic", sha=new_head, number=10)
        seen = len(mutations())
        with connect(host.restart()) as wire:
            for request_id, (route, payload, error) in saved.items():
                assert request(wire, route, repo, request_id=request_id, error=error) == payload
            first = next(iter(saved))
            request(wire, MERGE, repo, request_id=first, mergeMethod="rebase", error=rejected)
            assert len(mutations()) == seen, "A replay mutated the new target"
            request(wire, MERGE, repo)
            assert len(mutations()) == seen + 1, mutations()
            last = mutations()[-1]
            assert last["argv"][-1] == REST + "/10/merge", last
            assert last["body"] == {"sha": new_head, "merge_method": "squash"}, last

    assert PRIVATE not in host.log.read_text(), "Daemon logs exposed private forge data"
    print("PASS: three forge writes with opt-in, branch and head binding, and durable replay")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", type=Path, nargs=3, metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-forge-merge-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
