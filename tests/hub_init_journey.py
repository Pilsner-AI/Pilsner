#!/usr/bin/env python3
"""Drive the first-party Hub init wizard through a real Linux terminal."""
import errno
import json
import os
from pathlib import Path
import re
import secrets
import selectors
import subprocess
import sys
import tempfile
import time

from hub_login_journey import (
    ORGANIZATION,
    await_hub_address,
    check_no_secrets,
    child,
    json_payload,
    remaining,
    request,
)
from mcp_fixture import FixtureHost


WORKSPACE = b"Workspace: "
CONNECTION = b"Connection: "
AGENT = b"Agent: "
MODE = b"Mode: "
AUTHORIZED_USER = b"Authorized user: "
REPLACE = b"Replace existing file? [y/N]: "
DEPLOY = b"Deploy now? [y/N]: "
RETRY = b"Retry validation? [y/N]: "
MENU = ((WORKSPACE, b"1"), (CONNECTION, b"1"), (AGENT, b"1"), (MODE, b"2"), (AUTHORIZED_USER, b"octocat"))


def report_choices(binary, root, home, env, credentials, deadline, *permissions):
    registration = json_payload((home / "hub-worker.json").read_bytes())
    result = subprocess.run(
        [binary.with_name("pilsner-hub-connector"), "--saved", "--catalog-only",
         "--pilsner", binary, "--pilsner-home", home, "--state", root / "connector",
         "--allow-workspace", *registration["workspaces"], "--allow-provider", "codex",
         *permissions],
        cwd=root, env=env, stdin=subprocess.DEVNULL, capture_output=True,
        timeout=remaining(deadline, 12),
    )
    check_no_secrets(result.stdout + result.stderr, [*credentials, registration["token"]])
    assert result.returncode == 0, "Connector did not report permitted launch choices"
    return b"y"


def terminal(argv, cwd, env, credentials, deadline, choices, *, allow_early_exit=False, observe=None):
    master, slave = os.openpty()
    output = bytearray()
    try:
        with subprocess.Popen(
            argv, cwd=cwd, env=env, stdin=slave, stdout=slave, stderr=slave,
        ) as process:
            os.close(slave)
            slave = None
            try:
                with selectors.DefaultSelector() as reader:
                    reader.register(master, selectors.EVENT_READ)

                    def read():
                        assert reader.select(remaining(deadline, 15)), "Wizard stalled in terminal"
                        try:
                            chunk = os.read(master, 4096)
                        except OSError as error:
                            if error.errno != errno.EIO:
                                raise
                            chunk = b""
                        output.extend(chunk)
                        assert len(output) < 128 * 1024, "Wizard produced excessive output"
                        if observe and chunk:
                            observe(output)
                        return bool(chunk)

                    cursor = 0
                    for prompt, answer in choices:
                        while (index := output.find(prompt, cursor)) == -1 and read():
                            pass
                        if index == -1:
                            assert allow_early_exit, f"Missing wizard prompt: {prompt.decode().strip()}"
                            break
                        cursor = index + len(prompt)
                        if callable(answer):
                            answer = answer()
                        os.write(master, answer + b"\n")
                    while read():
                        pass
                status = process.wait(timeout=remaining(deadline, 5))
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait(timeout=5)
                check_no_secrets(output, credentials)
    finally:
        if slave is not None:
            os.close(slave)
        os.close(master)
    return status, bytes(output)


def main(binary, root):
    deadline = time.monotonic() + 165
    hub = binary.with_name("pilsner-hub")
    assert hub.is_file(), "Missing sibling pilsner-hub binary"
    repo, home = root / "checkout", root / "host"
    repo.mkdir()
    home.mkdir(mode=0o700)
    marker = root / "provider-ran"
    provider = root / "static-provider"
    provider.write_text('#!/bin/sh\n: > "$1"\nexit 99\n', encoding="ascii")
    provider.chmod(0o700)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"codex": {
            "command": str(provider),
            "args": [str(marker)],
            "probe": False,
            "models": [{"id": "vendor/main", "label": "Fixture model"}],
            "modes": [{"id": "review", "label": "Review", "args": []}],
            "defaultModel": "vendor/main",
        }},
    }), encoding="utf-8")
    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    for arguments in [
        ("init", "-q"),
        ("remote", "add", "origin", "git@github.com:fixture/review.git"),
        ("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
         "-c", "commit.gpgsign=false", "commit", "--allow-empty", "-qm", "Fixture checkout"),
    ]:
        subprocess.run(["git", *arguments], cwd=repo, env=env,
                       stdin=subprocess.DEVNULL, capture_output=True, check=True,
                       timeout=remaining(deadline, 8))

    bootstrap, hook_secret, slack_secret = (secrets.token_hex(32) for _ in range(3))
    credentials = [bootstrap, hook_secret, slack_secret]
    catalog = root / "integrations.json"
    catalog.write_text(json.dumps({"version": 1, "connections": [
        {"organization": ORGANIZATION, "provider": "github", "slug": "github",
         "accountLogin": "fixture", "accountType": "Organization", "repositories": ["fixture/review"]},
        {"organization": ORGANIZATION, "provider": "slack", "slug": "fixture-slack",
         "teamId": "T0FIXTURE", "teamName": "Fixture Slack"},
        {"organization": ORGANIZATION, "provider": "discord", "slug": "fixture-discord",
         "guildId": "123456789012345678", "guildName": "Fixture Discord"},
    ]}), encoding="utf-8")

    def run(*args, settings=env, success=True):
        result = subprocess.run(
            [binary, "--home", home, *args], cwd=repo, env=settings,
            stdin=subprocess.DEVNULL, capture_output=True, timeout=remaining(deadline, 15),
        )
        check_no_secrets(result.stdout + result.stderr, credentials)
        assert (result.returncode == 0) == success, f"Unexpected CLI status for {args[-1]}"
        return result

    def wizard(settings, choices, *, success=True, allow_early_exit=False):
        status, output = terminal(
            [binary, "--home", home, "hub", "init"], repo, settings, credentials, deadline, choices,
            allow_early_exit=allow_early_exit,
        )
        assert (status == 0) == success, "Unexpected Hub init outcome"
        assert not marker.exists(), "The wizard ran the local provider"
        return output

    def export_files(settings, directory, *names):
        output = run("--json", "hub", "export", str(directory), settings=settings)
        assert json_payload(output.stdout)["exported"] == len(names)
        assert {path.name for path in directory.iterdir()} == set(names)
        return {name: (directory / name).read_bytes() for name in names}

    def exported(settings, directory):
        return export_files(settings, directory, "github-help.yml")["github-help.yml"]

    with FixtureHost(binary, home, env) as host:
        host.start()
        workspace = json_payload(run("--json", "workspace", "create", repo).stdout)["id"]
        with child(
            [hub, "--database", root / "hub.sqlite", "--bind", "127.0.0.1:0",
             "--github-org", ORGANIZATION, "--integration-catalog", catalog],
            root, {**env, "PILSNER_HUB_BOOTSTRAP_TOKEN": bootstrap,
                   "PILSNER_HUB_GITHUB_SECRET": hook_secret,
                   "PILSNER_HUB_SLACK_ORG": ORGANIZATION,
                   "PILSNER_HUB_SLACK_CONNECTION": "fixture-slack",
                   "PILSNER_HUB_SLACK_SIGNING_SECRET": slack_secret,
                   "PILSNER_HUB_DISCORD_ORG": ORGANIZATION,
                   "PILSNER_HUB_DISCORD_CONNECTION": "fixture-discord",
                   "PILSNER_HUB_DISCORD_PUBLIC_KEY":
                       "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"},
            credentials,
        ) as service:
            origin = "http://" + await_hub_address(service, deadline, credentials)
            request(origin, "/v1/organizations", bootstrap,
                    {"id": ORGANIZATION, "title": "Wizard fixture"}, deadline, expected=201)

            def issue(scopes):
                key = request(origin, f"/v1/organizations/{ORGANIZATION}/keys", bootstrap,
                              {"scopes": scopes}, deadline, expected=201)["token"]
                credentials.append(key)
                return key

            enrollment = issue(["daemons:enroll"])
            configuration = issue(["configuration:validate", "configuration:install"])
            settings = {**env, "PILSNER_HUB_URL": origin, "PILSNER_HUB_API_KEY": configuration}
            attached = run("--json", "hub", "connect", origin, "--name", "fixture-worker",
                           "--permission", "hub.execute", "--allow-workspace", workspace,
                           settings={**env, "PILSNER_HUB_API_KEY": enrollment})
            token = json_payload((home / "hub-worker.json").read_bytes())["token"]
            credentials.append(token)
            check_no_secrets(attached.stdout + attached.stderr, credentials)

            authored = repo / ".paseo/triggers/github-help.yml"
            rejected = run("hub", "init", settings=settings, success=False)
            assert re.search(rb"tty|terminal|interactive", rejected.stdout + rejected.stderr, re.I)
            assert not authored.exists(), "Noninteractive init wrote a trigger"
            wizard(settings, ((WORKSPACE, b"q"),))
            assert not authored.exists(), "Cancelled init wrote a trigger"

            wizard(settings, (*MENU[:-1], (AUTHORIZED_USER, b"*")), success=False)
            assert not authored.exists(), "Invalid actor wrote a trigger"

            def change_before_deploy():
                authored.write_text("# modified while waiting\n", encoding="ascii")
                return b"y"

            cancelled = wizard(settings, (*MENU, (RETRY, b"")))
            assert b"--catalog-only" in cancelled and not authored.exists()
            report_choices(binary, root, home, env, credentials, deadline)
            # A connected worker without review permission cannot validate this mode.
            def permit_review():
                assert not authored.exists()
                return report_choices(binary, root, home, env, credentials, deadline,
                                      "--allow-mode", "codex=review")

            wizard(settings, (*MENU, (RETRY, permit_review), (DEPLOY, change_before_deploy)), success=False)
            assert authored.read_text() == "# modified while waiting\n"
            empty = run("--json", "hub", "export", str(root / "before-install"), settings=settings)
            assert json_payload(empty.stdout)["exported"] == 0
            wizard(settings, (*MENU, (REPLACE, b"y"), (DEPLOY, b"")))
            empty = run("--json", "hub", "export", str(root / "after-default"), settings=settings)
            assert json_payload(empty.stdout)["exported"] == 0
            selected = wizard(settings, (*MENU, (DEPLOY, b"y")))
            assert b"--allow-mode codex=review" in selected
            assert authored.is_file() and not authored.is_symlink()
            original = authored.read_bytes()
            document = original.decode("utf-8")
            assert re.search(r"(?m)^    mode: review$", document)
            for pattern in [
                r"github\.issue_comment_created\s*:",
                r"contains\s*:\s*['\"]?@pilsner",
                r"from_users\s*:\s*(?:\[\s*|\n\s*-\s*)['\"]?octocat",
                rf"workspace\s*:\s*['\"]?{re.escape(workspace)}",
            ]:
                assert re.search(pattern, document), "Authored trigger does not match wizard choices"
            assert exported(settings, root / "export-first") == original, (
                "Hub export differs from the authored YAML"
            )

            modified = original + b"\n# Leave this local edit alone.\n"
            authored.write_bytes(modified)
            wizard(settings, (*MENU, (REPLACE, b"n")))
            assert authored.read_bytes() == modified, "Declined replacement modified the trigger"
            assert exported(settings, root / "export-after-decline") == original

            # A local overwrite is not permission to replace an active remote rule.
            wizard(settings, (*MENU[:-1], (AUTHORIZED_USER, b"other-user"),
                              (REPLACE, b"y"), (DEPLOY, b"y")), success=False)
            assert b"other-user" in authored.read_bytes()
            assert exported(settings, root / "export-after-conflict") == original

            outside = root / "protected.yml"
            outside.write_bytes(b"outside fixture must not be changed\n")
            authored.unlink()
            authored.symlink_to(outside)
            wizard(settings, (*MENU, (REPLACE, b"y")), success=False, allow_early_exit=True)
            assert authored.is_symlink(), "Wizard replaced a symlink destination"
            assert outside.read_bytes() == b"outside fixture must not be changed\n"
            expected_exports = {"github-help.yml": original}
            dispatch = issue(["dispatch"])
            event_path = f"/v1/organizations/{ORGANIZATION}/events"
            for chat, choice, label, actor, other_actor, invalid_actors in [
                ("slack", b"2", b"Slack - Fixture Slack", "U0FIXTURE", "U0OTHER",
                 (b"@fixture", b"u0fixture", b"T0FIXTURE")),
                ("discord", b"3", b"Discord - Fixture Discord", "234567890123456789",
                 "345678901234567890", (b"Fixture User", b"0", b"18446744073709551616")),
            ]:
                name = f"{chat}-help.yml"
                path = authored.with_name(name)
                source, slug = f"{chat}.mention", f"fixture-{chat}"
                select = ((WORKSPACE, b"1"), (CONNECTION, choice), (AGENT, b"1"), (MODE, b"1"))
                for invalid in invalid_actors:
                    wizard(settings, (*select, (AUTHORIZED_USER, invalid)), success=False)
                    assert not path.exists(), f"Invalid {chat} actor wrote a trigger"

                output = wizard(settings, (*select, (AUTHORIZED_USER, actor.encode()), (DEPLOY, b"y")))
                assert label in output, f"Wizard did not list {chat} connection"
                assert path.is_file() and not path.is_symlink()
                expected_exports[name] = path.read_bytes()
                document = expected_exports[name].decode("utf-8")
                assert not re.search(r"(?m)^    (mode|thinkingOptionId):", document)
                for pattern in [
                    rf"(?m)^  {re.escape(source)}:\s*$",
                    rf"(?m)^    connection:\s*{re.escape(slug)}\s*$",
                    rf"""(?m)^      from_users:\s*\n      - (?:'{actor}'|"{actor}"|{actor})$""",
                    rf"(?m)^    workspace:\s*['\"]?{re.escape(workspace)}['\"]?\s*$",
                ]:
                    assert re.search(pattern, document), f"{chat} trigger does not match wizard choices"
                assert not re.search(r"(?m)^\s*(repo|contains):", document), (
                    f"{chat} trigger has a GitHub filter"
                )

                # Send normalized provider events locally without starting a worker or connector.
                for candidate in (other_actor, actor):
                    receipt = request(origin, event_path, dispatch, {
                        "delivery_key": f"{chat}-{candidate}",
                        "event": {"source": source, "connection": slug, "actor": candidate,
                                  "body": "Fixture message"},
                    }, deadline, expected=202)
                    if candidate == actor:
                        assert len(receipt["run_ids"]) == 1 and receipt["disposition"] is None, (
                            f"{chat} trigger did not match the authorized actor"
                        )
                    else:
                        assert (receipt["run_ids"], receipt["disposition"]) == ([], "trigger_filters_rejected"), (
                            f"{chat} trigger did not reject the other actor"
                        )

            # A catalog refresh must not claim the pending Slack or Discord work.
            report_choices(binary, root, home, env, credentials, deadline,
                           "--allow-mode", "codex=review")
            assert export_files(settings, root / "export-chat", *expected_exports) == expected_exports, (
                "Hub export differs from the authored GitHub, Slack or Discord YAML"
            )
            assert not marker.exists(), "The wizard or deploy started a local provider"
            assert json_payload(run("--json", "agent", "list").stdout) == [], (
                "Trigger setup submitted a prompt"
            )


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-hub-init-") as temp:
        main(Path(sys.argv[1]).resolve(strict=True), Path(temp).resolve())
    print("PASS: Hub init terminal prompts, cancellation, protected authoring, chat actor matching and exact export")
