#!/usr/bin/env python3
"""Exercise pinned forge read requests over a disposable loopback host."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


REPO = "fixture/demo"
PRIVATE = "forge-fixture-private-marker"
BAD_URL = "https://user:forge-fixture-private-marker@github.com/fixture/demo"

GH = r'''
import json
import os
from pathlib import Path
import subprocess
import sys
from urllib.parse import parse_qs, urlsplit

PRIVATE = "forge-fixture-private-marker"
repo = "fixture/demo"
web = "https://github.com/" + repo
unsafe = "https://user:" + PRIVATE + "@github.com/" + repo
args = sys.argv[1:]
event = args[0]
assert os.environ["GH_PROMPT_DISABLED"] == "1"
assert os.environ["GIT_TERMINAL_PROMPT"] == "0"
assert "GH_TOKEN" not in os.environ and "GITHUB_TOKEN" not in os.environ
with open(os.environ["FORGE_FIXTURE_AUDIT"], "a", encoding="utf-8") as out:
    out.write(json.dumps(args) + "\n")

def fail():
    print(PRIVATE, file=sys.stderr)
    sys.exit(1)

def emit(value):
    print(json.dumps(value))

def head():
    expected = os.getenv("FORGE_FIXTURE_HEAD")
    if expected:
        return expected
    return subprocess.check_output(
        ["/usr/bin/git", "rev-parse", "--verify", "HEAD"],
        env={"PATH":os.defpath,"GIT_CONFIG_NOSYSTEM":"1","GIT_CONFIG_GLOBAL":os.devnull},
        text=True,
    ).strip()

if args == ["auth", "status", "--hostname", "github.com"]:
    if Path("forge-unauth").exists():
        print("Not logged in: " + PRIVATE, file=sys.stderr)
        sys.exit(1)
elif args[:6] == ["pr", "view", "9", "--repo", "github.com/" + repo, "--json"]:
    assert len(args) == 7 and "headRefOid" in args[6]
    if Path("forge-fail").exists():
        fail()
    emit({"number":9,"title":"Fixture change","url":web+"/pull/9","state":"OPEN",
          "baseRefName":"main","headRefName":"topic","headRefOid":head(),
          "body":"Pinned fixture discussion","isDraft":False,"mergeable":"MERGEABLE",
          "reviewDecision":"APPROVED","labels":[{"name":"fixture"}],
          "statusCheckRollup":[{"name":"tests","status":"COMPLETED","conclusion":"FAILURE",
                               "detailsUrl":web+"/actions/runs/42/job/55","workflowName":"CI"}]})
elif args == ["api", "--hostname", "github.com", "--method", "POST", "--input", "-", "graphql"]:
    request = json.load(sys.stdin)
    assert request["query"].strip().startswith("query PullRequestStatusFacts(")
    assert "mutation" not in request["query"]
    assert request["variables"] == {"owner":"fixture","name":"demo","number":9}
    emit({"data":{"repository":{"nameWithOwner":repo,"viewerDefaultMergeMethod":"SQUASH",
        "autoMergeAllowed":True,"squashMergeAllowed":True,
        "pullRequest":{"number":9,"baseRefName":"main","headRefName":"topic","headRefOid":head(),
        "mergeStateStatus":"BLOCKED","autoMergeRequest":None,"viewerCanEnableAutoMerge":True,
        "isMergeQueueEnabled":False,"isInMergeQueue":False}}}})
elif args == ["api repos/" + repo] or args[:2] == ["api", "repos"]:
    # GitHub App installation tokens have no user identity for `gh auth
    # status`; the forge client probes the scoped repository endpoint instead.
    assert args in (["api repos/" + repo], ["api", "repos", repo])
    if Path("forge-unauth").exists():
        fail()
    emit({"full_name": repo, "private": True})
elif args[:5] == ["api", "--hostname", "github.com", "--method", "GET"]:
    assert len(args) == 6, args
    if Path("forge-fail").exists():
        fail()
    parsed = urlsplit(args[5])
    params = parse_qs(parsed.query)
    path = parsed.path
    if path == "repos/" + repo + "/pulls":
        assert params["state"] == ["open"]
        emit([{"number":9,"title":"Fixture change","html_url":web+"/pull/9","state":"open",
               "base":{"ref":"main"},"head":{"ref":"topic","sha":head()}}])
    elif path == "search/issues":
        assert params.get("per_page") == ["8"], params
        assert params["q"][0].startswith("repo:" + repo), params
        def item(number, title, url, **fields):
            return {"number":number,"title":title,"html_url":url,"state":"open",
                    "body":"fixture body","labels":[{"name":"fixture"}],**fields}
        emit({"items":[item(4,"Fixture issue",web+"/issues/4"),
                       item(9,"Fixture change",web+"/pull/9",pull_request={}),
                       item(71,PRIVATE,"https://github.com/foreign/secret/issues/71"),
                       item(72,PRIVATE,unsafe+"/issues/72")]})
    elif path == "repos/" + repo + "/issues/9/comments":
        emit([{"id":12,"user":{"login":"fixture","avatar_url":unsafe},
               "body":"Fixture comment","created_at":"2025-01-01T00:00:00Z",
               "html_url":web+"/pull/9#issuecomment-12"}])
    elif path == "repos/" + repo + "/pulls/9/reviews":
        emit([{"id":13,"user":{"login":"reviewer"},"state":"APPROVED",
               "body":"Fixture review","submitted_at":"2025-01-02T00:00:00Z",
               "html_url":web+"/pull/9#pullrequestreview-13"}])
    elif path == "repos/" + repo + "/check-runs/55":
        emit({"id":55,"name":"tests","status":"completed","conclusion":"failure",
              "html_url":web+"/runs/55","details_url":unsafe,
              "output":{"title":"Fixture check","summary":"One failing line","text":None}})
    elif path == "repos/" + repo + "/check-runs/55/annotations":
        emit([{"path":"fixture.txt","start_line":3,"end_line":3,
               "annotation_level":"failure","message":"Fixture annotation"}])
    else:
        raise AssertionError(args)
else:
    raise AssertionError(args)
'''

METHODS = (
    ("checkout_pr_status_request", "checkout_pr_status_response", {}),
    ("pull_request_timeline_request", "pull_request_timeline_response",
     {"prNumber": 9, "repoOwner": "fixture", "repoName": "demo"}),
    ("forge.search.request", "forge.search.response", {"query": "fixture", "limit": 8}),
    ("github_search_request", "github_search_response", {"query": "fixture", "limit": 8}),
    ("checkout.forge.get_check_details.request", "checkout.forge.get_check_details.response",
     {"checkRunId": 55, "repoOwner": "fixture", "repoName": "demo"}),
    ("checkout.github.get_check_details.request", "checkout.github.get_check_details.response",
     {"checkRunId": 55, "repoOwner": "fixture", "repoName": "demo"}),
)


def write_gh(path):
    path.write_text("#!/usr/bin/python3\n" + GH, encoding="utf-8")
    path.chmod(0o700)


def read(wire, method, workspace, *, denied=False, **overrides):
    kind, response, fields = method
    request_id = str(uuid4())
    wire.send(kind, cwd=str(workspace), requestId=request_id, **{**fields, **overrides})
    payload = wire.receive("error" if denied else response, request_id, timeout=12)
    assert PRIVATE not in json.dumps(payload), "Forge response exposed private fixture data"
    return payload


def exercise(binary, root):
    home, repo, outside = (root / name for name in ("home", "workspace", "unregistered"))
    for directory in (home, repo, outside):
        directory.mkdir(mode=0o700)
    gh, audit = root / "fixture-gh", root / "audit.jsonl"
    write_gh(gh)
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
           "GH_TOKEN": PRIVATE, "GITHUB_TOKEN": PRIVATE}
    git = shutil.which("git", path=os.defpath)
    assert git and Path(git).is_absolute()
    for directory in (repo, outside):
        (directory / "fixture.txt").write_text("fixture\n", encoding="utf-8")
        for args in (("init", "-q", "-b", "topic"), ("add", "fixture.txt"),
                     ("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                      "commit", "-qm", "fixture")):
            subprocess.run([git, *args], cwd=directory, env=env, capture_output=True,
                           check=True, timeout=15)
    for directory, target in [(repo, REPO), (outside, "foreign/secret")]:
        subprocess.run([git, "remote", "add", "origin", f"https://github.com/{target}.git"],
                       cwd=directory, env=env, check=True, timeout=15)
    config = home / "config.json"
    config.touch(mode=0o600)

    def write_config(network):
        config.write_text(json.dumps({
            "listen": "127.0.0.1:0",
            "providers": {provider: {"disabled": True}
                          for provider in ("claude", "codex", "copilot", "opencode", "pi", "omp")},
            "forge": {"allowNetwork": network, "gh": str(gh), "git": git,
                      "env": {"FORGE_FIXTURE_AUDIT": str(audit)}},
        }), encoding="utf-8")

    def calls():
        return [json.loads(line) for line in audit.read_text().splitlines()] if audit.exists() else []

    def connect(endpoint):
        credential = (home / "runtime/local-credential").read_text().strip()
        return Wire(endpoint["listen"], credential, "forge-read-fixture")

    write_config(True)
    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        created = subprocess.run([binary, "--home", home, "--json", "workspace", "create", repo],
                       cwd=repo, env=env, capture_output=True, check=True, timeout=60)
        with connect(endpoint) as wire:
            for method in METHODS:
                denied = read(wire, method, outside, denied=True)
                assert "workspace directory not registered" in denied["message"], denied
            assert not calls(), "Unregistered requests started a forge tool"

            # Ordinary folders and subfolder grants must return typed empty
            # status without letting Git discover the containing repository.
            for folder in (root / "plain", repo / "nested"):
                folder.mkdir()
                subprocess.run([binary, "--home", home, "--json", "workspace", "create", folder],
                               cwd=folder, env=env, capture_output=True, check=True, timeout=60)
                empty = read(wire, METHODS[0], folder)
                assert empty["status"] is None and empty["authState"] == "no_remote", empty
                assert empty["error"] is None and not empty["githubFeaturesEnabled"], empty
                assert not read(wire, METHODS[2], folder)["items"]
                assert not calls(), "A folder read invoked the parent repository's forge"

            status, timeline, modern, legacy, check, old_check = (
                read(wire, method, repo) for method in METHODS
            )
            assert status["error"] is None and status["forge"] == "github", status
            assert status["githubFeaturesEnabled"] and status["authState"] == "authenticated", status
            assert status["status"]["number"] == 9 and status["status"]["repoName"] == "demo", status
            assert timeline["error"] is None and timeline["prNumber"] == 9, timeline
            assert timeline["truncated"] is False, timeline
            assert [(row["kind"], row["id"]) for row in timeline["items"]] == [
                ("comment", "12"), ("review", "13"),
            ], timeline
            assert timeline["items"][0]["avatarUrl"] is None
            assert timeline["items"][1]["reviewState"] == "approved"
            for payload, kind in ((modern, "change_request"), (legacy, "pr")):
                assert payload["error"] is None and payload["authState"] == "authenticated", payload
                assert {(item["kind"], item["number"], item["projectPath"]) for item in payload["items"]} == {
                    ("issue", 4, REPO), (kind, 9, REPO),
                }, payload
            assert legacy["featuresEnabled"] and legacy["githubFeaturesEnabled"], legacy
            for method, kind in ((METHODS[2], "issue"), (METHODS[3], "pr")):
                filtered = read(wire, method, repo, kinds=[kind])
                assert [item["kind"] for item in filtered["items"]] == [kind], filtered
            for payload in (check, old_check):
                assert payload["error"] is None and payload["success"], payload
                detail = payload["details"]
                assert detail["checkRunId"] == 55 and detail["detailsUrl"] is None, payload
                assert detail["annotations"] == [{
                    "path": "fixture.txt", "startLine": 3, "endLine": 3,
                    "annotationLevel": "failure", "message": "Fixture annotation",
                }], detail

            before = [args for args in calls() if args[0] != "auth"]
            wrong = read(wire, METHODS[1], repo, repoName="secret")
            assert wrong["error"]["kind"] == "forbidden" and not wrong["items"], wrong
            for method in METHODS[-2:]:
                wrong = read(wire, method, repo, repoOwner="foreign")
                assert not wrong["success"] and wrong["details"] is None and wrong["error"], wrong
            denied = read(wire, METHODS[2], repo, query="repo:foreign/secret")
            assert not denied["items"] and denied["error"], denied
            assert before == [args for args in calls() if args[0] != "auth"], "Denied reads reached a forge API"

            (repo / "forge-fail").touch()
            for method in METHODS:
                payload = read(wire, method, repo)
                assert payload["error"], (method, payload)
            (repo / "forge-fail").unlink()
            (repo / "forge-unauth").touch()
            legacy = read(wire, METHODS[3], repo)
            assert not legacy["githubFeaturesEnabled"] and not legacy["featuresEnabled"]
            assert not legacy["items"] and legacy["authState"] == "unauthenticated", legacy
            (repo / "forge-unauth").unlink()

        workspace_id = json.loads(created.stdout)["id"]
        for trusted in (False, True):
            settings = json.loads(config.read_text())
            settings["forge"]["allowWrites"] = True
            settings["trustedWorkspaces"] = [workspace_id] if trusted else []
            config.write_text(json.dumps(settings))
            with connect(host.restart()) as wire:
                status = read(wire, METHODS[0], repo)["status"]
                assert status["github"]["viewerCanEnableAutoMerge"] is trusted, status
                assert status["github"]["repository"]["squashMergeAllowed"] is trusted, status
                assert status["forgeSpecific"] == {**status["github"], "forge": "github"}, status

        write_config(False)
        seen = len(calls())
        with connect(host.restart()) as wire:
            status = read(wire, METHODS[0], repo)
            assert status["status"] is None and not status["githubFeaturesEnabled"], status
            search = read(wire, METHODS[3], repo)
            assert not search["items"] and not search["featuresEnabled"], search
            for method in (METHODS[1], *METHODS[-2:]):
                assert read(wire, method, repo)["error"]
        assert seen == len(calls()), "Network opt-out started a forge tool"
    assert PRIVATE not in host.log.read_text(), "Daemon logs exposed private forge data"
    assert all(
        (args[0] in ("auth", "pr", "api") or args[0].startswith("api repos/"))
        and (args[0] != "api" or args[0].startswith("api repos/") or args[1:2] == ["repos"]
             or args[4] == "GET" or args[4:] == ["POST", "--input", "-", "graphql"])
        for args in calls()
    )
    print("PASS: six forge reads with local credentials, repository checks, and network opt-out")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-forge-read-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve())
