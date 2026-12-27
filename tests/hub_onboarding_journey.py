#!/usr/bin/env python3
"""Drive Hub init from an unregistered local home through a Linux terminal."""
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys
import tempfile
import time
import urllib.request

from hub_init_journey import (
    AGENT, AUTHORIZED_USER, CONNECTION, DEPLOY, RETRY, WORKSPACE, report_choices, terminal,
)
from hub_login_journey import (
    DECISION_PATH,
    ORGANIZATION,
    PROMPT,
    NoRedirect,
    await_hub_address,
    check_no_secrets,
    child,
    json_payload,
    remaining,
    request,
)
from mcp_fixture import FixtureHost


REGISTER = b"Register this machine? [y/N]: "
ACCESS = b"Set up workspace access? [y/N]: "
CREATE = b"Create a local workspace here? [y/N]: "
ALLOW = b"Allow Hub to run agents in this workspace? [y/N]: "
TRIGGER = ((CONNECTION, b"1"), (AGENT, b"1"), (AUTHORIZED_USER, b"octocat"))


def journey(binary, root, *, resume):
    deadline = time.monotonic() + 165
    root.mkdir()
    home, repo = root / "host", root / "checkout"
    home.mkdir(mode=0o700)
    repo.mkdir()
    registration = home / "hub-worker.json"
    authored = repo / ".paseo/triggers/github-help.yml"
    provider, marker = root / "fixture-provider", root / "provider-ran"
    provider.write_text('#!/bin/sh\n: > "$1"\nexit 99\n', encoding="ascii")
    provider.chmod(0o700)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"codex": {
            "command": str(provider),
            "args": [str(marker)],
            "probe": False,
            "models": [{"id": "vendor/main", "label": "Fixture model"}],
            "defaultModel": "vendor/main",
        }},
    }), encoding="utf-8")
    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    for args in [
        ("init", "-q"),
        ("remote", "add", "origin", "git@github.com:fixture/review.git"),
        ("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
         "-c", "commit.gpgsign=false", "commit", "--allow-empty", "-qm", "Fixture checkout"),
    ]:
        subprocess.run(["git", *args], cwd=repo, env=env, stdin=subprocess.DEVNULL,
                       capture_output=True, check=True, timeout=remaining(deadline, 8))

    bootstrap, hook_secret = secrets.token_hex(32), secrets.token_hex(32)
    credentials = [bootstrap, hook_secret]
    catalog = root / "integrations.json"
    catalog.write_text(json.dumps({"version": 1, "connections": [{
        "organization": ORGANIZATION, "provider": "github", "slug": "github",
        "accountLogin": "fixture", "accountType": "Organization",
        "repositories": ["fixture/review"],
    }]}), encoding="utf-8")
    hub = binary.with_name("pilsner-hub")
    assert hub.is_file(), "Missing sibling pilsner-hub binary"
    with FixtureHost(binary, home, env) as host, child(
        [hub, "--database", root / "hub.sqlite", "--bind", "127.0.0.1:0",
         "--github-org", ORGANIZATION, "--integration-catalog", catalog],
        root, {**env, "PILSNER_HUB_BOOTSTRAP_TOKEN": bootstrap,
               "PILSNER_HUB_GITHUB_SECRET": hook_secret}, credentials,
    ) as service:
        host.start()
        origin = "http://" + await_hub_address(service, deadline, credentials)
        org_path = f"/v1/organizations/{ORGANIZATION}"
        request(origin, "/v1/organizations", bootstrap,
                {"id": ORGANIZATION, "title": "Onboarding fixture"}, deadline, expected=201)

        def issue(scopes):
            key = request(origin, org_path + "/keys", bootstrap,
                          {"scopes": scopes}, deadline, expected=201)["token"]
            credentials.append(key)
            return key

        scopes = ["daemons:enroll", "configuration:validate", "configuration:install"]
        setup_key = issue(scopes if resume else ["cli:authorize", *scopes])
        activity_key = issue(["activity"])
        settings = {**env, "PILSNER_HUB_URL": origin, "PILSNER_HUB_API_KEY": setup_key} if resume else env
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())

        def get(path, token):
            req = urllib.request.Request(origin + path, headers={"Authorization": "Bearer " + token})
            with opener.open(req, timeout=remaining(deadline, 5)) as response:
                assert response.status == 200
                data = response.read()
            check_no_secrets(data, credentials)
            return json_payload(data)

        def cli(*args, fixture_env=env):
            result = subprocess.run([binary, "--home", home, "--json", *args], cwd=repo,
                                    env=fixture_env, stdin=subprocess.DEVNULL, capture_output=True,
                                    timeout=remaining(deadline, 15))
            check_no_secrets(result.stdout + result.stderr, credentials)
            assert result.returncode == 0, f"Unexpected CLI status for {' '.join(args)}"
            return json_payload(result.stdout)

        def saved():
            row = json_payload(registration.read_bytes())
            if row["token"] not in credentials:
                credentials.append(row["token"])
            return row

        def wizard(*choices, observe=None):
            status, output = terminal(
                [binary, "--home", home, "hub", "init"], repo, settings, credentials, deadline, choices,
                observe=observe,
            )
            if registration.is_file():
                saved()
                check_no_secrets(output, credentials)
            assert status == 0, "Hub init did not finish successfully"
            assert not marker.exists(), "Hub init launched the fixture provider"

        def publish():
            assert not authored.exists(), "Wrote a trigger without a fresh connector report"
            return report_choices(binary, root, home, env, credentials, deadline)

        def worker(workspaces, revision, previous=None):
            row = saved()
            assert row["origin"] == origin
            assert row["workspaces"] == workspaces and row.get("grantRevision", 0) == revision
            assert "pendingWorkspaces" not in row
            if previous is not None:
                assert row["id"] == previous["id"] and row["token"] == previous["token"], (
                    "Granting access replaced the saved worker identity"
                )
            remote = get(f"/v1/workers/{row['id']}", row["token"])
            assert remote["id"] == row["id"] and remote["workspaces"] == workspaces
            assert remote["grantRevision"] == revision and remote["lastSeenMs"] is None
            return row

        def untouched():
            assert not authored.exists(), "Hub init authored a trigger before workspace approval"
            assert cli("agent", "list") == [], "Hub init submitted a local prompt"

        def current_workspace(*other_workspaces):
            rows = cli("workspace", "ls")
            matching = [row["workspaceId"] for row in rows if row["cwd"] == str(repo)]
            assert len(matching) == 1, "Hub init did not create exactly one workspace for this checkout"
            assert {row["workspaceId"] for row in rows} == {matching[0], *other_workspaces}
            return matching[0]

        assert cli("workspace", "ls") == [] and not registration.exists()
        if resume:
            wizard((REGISTER, b""))
        else:
            endpoint = (b"Self-hosted Hub URL: ", origin.encode())
            sign_in = b"Start browser sign-in? [y/N]: "
            wizard(endpoint, (sign_in, b""))
            assert not (home / "hub-credentials.json").exists()
            approved = False

            def approve(output):
                nonlocal approved
                if approved:
                    return
                match = re.search(PROMPT.format(origin=re.escape(origin)).encode(), output)
                if not match:
                    return
                response = request(origin, DECISION_PATH, setup_key, {
                    "userCode": match[1].decode(), "organizationId": ORGANIZATION,
                    "decision": "approve", "scopes": scopes,
                }, deadline)
                assert response == {"status": "approved"}
                approved = True

            wizard(endpoint, (sign_in, b"y"), (REGISTER, b""), observe=approve)
            assert approved and (home / "hub-credentials.json").is_file()
        assert not registration.exists() and cli("workspace", "ls") == []
        untouched()

        if resume:
            wizard((REGISTER, b"y"), (ACCESS, b""))
            presence = worker([], 0)
            assert cli("workspace", "ls") == []
            untouched()

            wizard((ACCESS, b"y"), (CREATE, b""))
            worker([], 0, presence)
            assert cli("workspace", "ls") == []
            untouched()

            wizard((ACCESS, b"y"), (CREATE, b"y"), (ALLOW, b""))
            worker([], 0, presence)
            workspace = current_workspace()
            untouched()

            unrelated = root / "unrelated"
            unrelated.mkdir()
            other_workspace = cli("workspace", "create", str(unrelated))["id"]
            wizard((ACCESS, b"y"), (WORKSPACE, b"1"), (ALLOW, b"y"), *TRIGGER,
                   (RETRY, publish), (DEPLOY, b""))
            assert current_workspace(other_workspace) == workspace
            worker([workspace], 1, presence)
        else:
            presence = workspace = None

            def approve_workspace():
                nonlocal presence, workspace
                presence = worker([], 0)
                workspace = current_workspace()
                return b"y"

            wizard((REGISTER, b"y"), (ACCESS, b"y"), (CREATE, b"y"), (ALLOW, approve_workspace),
                   *TRIGGER, (RETRY, publish), (DEPLOY, b"y"))
            assert current_workspace() == workspace
            worker([workspace], 1, presence)

        assert authored.is_file() and not authored.is_symlink()
        original = authored.read_bytes()
        assert re.search(rb"(?m)^    workspace: " + re.escape(workspace.encode()) + rb"$", original)
        export = root / "export"
        assert cli("hub", "export", str(export), fixture_env=settings)["exported"] == (0 if resume else 1)
        if not resume:
            assert (export / authored.name).read_bytes() == original
        assert get(org_path + "/activity?view=runs", activity_key)["runs"] == []
        assert cli("agent", "list") == [] and not marker.exists(), "Hub init launched or queued an agent"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-hub-onboarding-") as temp:
        root = Path(temp).resolve()
        binary = Path(sys.argv[1]).resolve(strict=True)
        journey(binary, root / "direct", resume=False)
        journey(binary, root / "resumed", resume=True)
    print("PASS: Hub init registration, workspace consent, resumed setup and trigger authoring")
