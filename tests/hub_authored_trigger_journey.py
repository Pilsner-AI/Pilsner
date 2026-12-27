#!/usr/bin/env python3
"""Deploy and execute local ordinary trigger YAML across a real Hub restart."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import secrets
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.request

from hub_login_journey import await_hub_address, check_no_secrets, child, remaining, request
from mcp_fixture import FixtureHost


def provider(log):
    for line in sys.stdin:
        call = json.loads(line)
        method = call["method"]
        if method == "initialize":
            result = {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}
        elif method in ("session/new", "session/load"):
            result = {"sessionId": "synthetic-authored-session"}
        elif method == "session/prompt":
            prompt = "".join(part["text"] for part in call["params"]["prompt"] if part["type"] == "text")
            with Path(log).open("a") as file:
                file.write(prompt + "\n")
            result = {"stopReason": "end_turn"}
        else:
            raise AssertionError(method)
        print(json.dumps({"jsonrpc": "2.0", "id": call["id"], "result": result}), flush=True)


def exercise(binary, root):
    deadline = time.monotonic() + 120
    home = root / "host"
    repo = root / "checkout"
    for folder in (home, repo):
        folder.mkdir(mode=0o700)
    database = root / "hub.sqlite"
    calls = root / "provider-prompts"
    trigger_dir = repo / ".paseo/triggers"
    trigger_dir.mkdir(parents=True)
    bootstrap = secrets.token_hex(32)
    credentials = [bootstrap]
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}
    profiles = {name: {"disabled": True, "probe": False}
                for name in ("codex", "claude", "opencode", "pi", "omp", "copilot", "muse")}
    profiles["fixture-acp"] = {"adapter": "acp", "command": sys.executable, "probe": False,
                               "args": ["-B", str(Path(__file__).resolve()), "--provider", str(calls)]}
    (home / "config.json").write_text(json.dumps({"listen": "127.0.0.1:0", "providers": profiles}))

    def run(*args, extra=None, ok=True):
        process = subprocess.run([binary, "--home", home, "--json", *args], cwd=repo,
                                 env={**env, **(extra or {})}, stdin=subprocess.DEVNULL,
                                 capture_output=True, timeout=remaining(deadline, 20))
        check_no_secrets(process.stdout + process.stderr, credentials)
        assert (process.returncode == 0) == ok, (args[:2], process.stderr.decode())
        return json.loads(process.stdout) if ok else process.stderr

    @contextmanager
    def hub(bind="127.0.0.1:0"):
        with child([binary.with_name("pilsner-hub"), "--database", database, "--bind", bind],
                   root, {**env, "PILSNER_HUB_BOOTSTRAP_TOKEN": bootstrap}, credentials) as process:
            yield await_hub_address(process, deadline, credentials)

    with FixtureHost(binary, home, env) as host:
        host.start()
        workspace = run("workspace", "create", repo)["id"]

        def yaml(name, *, profile="fixture-acp", workspace_id=workspace, marker="first"):
            return f"""name: {name}
on: {{manual.run: {{}}}}
inputs:
  target: {{type: string, required: true, choices: [test, prod]}}
run:
  target: {{workspace: {workspace_id}}}
  agent: {{provider: {profile}}}
  continuation: {{mode: new}}
  prompt: Check {marker} ${{{{ paseo.inputs.target }}}}
"""

        rule = trigger_dir / "alpha.yml"
        rule.write_text(yaml("alpha"))
        other = trigger_dir / "zulu.yml"

        def catalog(origin, worker, token):
            return request(origin, f"/v1/workers/{worker}/claim", token, {},
                           deadline, expected=200)["job"]

        def activity(origin, org, run_id, key):
            req = urllib.request.Request(origin + org + "/activity/runs/" + run_id,
                                         headers={"Authorization": "Bearer " + key})
            with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(
                req, timeout=remaining(deadline, 5)
            ) as response:
                return json.load(response)

        def connector(*flags):
            result = subprocess.run([binary.with_name("pilsner-hub-connector"), "--saved",
                                     "--pilsner", binary, "--pilsner-home", home, "--state", root / "connector",
                                     "--allow-workspace", workspace, "--allow-provider", "fixture-acp", *flags],
                                    cwd=repo, env=env, timeout=remaining(deadline, 25), capture_output=True)
            check_no_secrets(result.stdout + result.stderr, credentials)
            assert result.returncode == 0, result.stderr.decode()

        def dispatch(settings, delivery):
            return run("hub", "run", "alpha", "--input", "target=prod", "--delivery-key", delivery,
                       extra=settings)

        with hub() as address:
            origin = "http://" + address
            org = "/v1/organizations/reference"
            foreign = "/v1/organizations/foreign"

            def issue(path, scopes):
                secret = request(origin, path + "/keys", bootstrap, {"scopes": scopes},
                                 deadline, expected=201)["token"]
                credentials.append(secret)
                return secret

            for name in ("reference", "foreign"):
                request(origin, "/v1/organizations", bootstrap, {"id": name, "title": name},
                        deadline, expected=201)
            enroll = issue(org, ["daemons:enroll"])
            configure = issue(org, ["configuration:validate", "configuration:install", "runs:dispatch", "activity"])
            validate = issue(org, ["configuration:validate"])
            other_org = issue(foreign, ["configuration:validate", "configuration:install", "runs:dispatch"])
            settings = {"PILSNER_HUB_URL": origin, "PILSNER_HUB_API_KEY": configure}
            run("hub", "connect", origin, "--name", "granted", "--permission", "hub.execute",
                "--allow-workspace", workspace, extra={"PILSNER_HUB_API_KEY": enroll})
            registration = json.loads((home / "hub-worker.json").read_text())
            worker, token = registration["id"], registration["token"]
            credentials.append(token)
            sibling = request(origin, org + "/workers", bootstrap, {"name": "other-worker", "workspaces": [workspace]},
                              deadline, expected=201)
            credentials.append(sibling["token"])

            run("hub", "deploy", "--dry-run", extra=settings, ok=False)
            connector("--catalog-only")
            assert run("hub", "deploy", "--dry-run", extra=settings)[0]["valid"]
            run("hub", "deploy", extra={**settings, "PILSNER_HUB_API_KEY": validate}, ok=False)
            run("hub", "deploy", extra={**settings, "PILSNER_HUB_API_KEY": other_org}, ok=False)
            other.write_text(yaml("zulu", profile="ungranted"))
            run("hub", "deploy", extra=settings, ok=False)
            other.unlink()

            def revision_count():
                with sqlite3.connect(database) as db:
                    return db.execute("SELECT count(*) FROM trigger_revisions").fetchone()[0]

            assert revision_count() == 0
            outside = root / "protected.yaml"
            outside.write_text(yaml("zulu"))
            other.symlink_to(outside)
            run("hub", "deploy", extra=settings, ok=False)
            assert revision_count() == 0
            other.unlink()
            installed = run("hub", "deploy", extra=settings)
            assert len(installed) == 1 and installed[0]["version"] == 1
            assert run("hub", "deploy", extra=settings) == installed
            assert revision_count() == 1
            run("hub", "run", "alpha", "--input", "target=prod",
                extra={**settings, "PILSNER_HUB_API_KEY": other_org}, ok=False)
            first = dispatch(settings, "pinned-first")
            assert not calls.exists()
            assert catalog(origin, sibling["id"], sibling["token"]) is None
            offer = catalog(origin, worker, token)
            assert offer["run_id"] == first["triggerRunId"] and offer["attempt"] == 1
            rule.write_text(yaml("alpha", marker="second"))
            updated = run("hub", "deploy", extra=settings)
            assert updated[0]["version"] == 2 and updated[0]["triggerId"] == installed[0]["triggerId"]
            assert revision_count() == 2

        with sqlite3.connect(database) as db:
            # Process restart simulates a lost leased job without waiting 30 seconds.
            assert db.execute("UPDATE runs SET lease_until_ms=0 WHERE id=?", (offer["run_id"],)).rowcount == 1

        with hub(address):
            assert catalog(origin, worker, token) is None, "Restart trusted an expired launch catalog"
            connector("--once")  # publishes fresh choices, reclaims the same revision, uses the real daemon
            first_detail = activity(origin, org, offer["run_id"], configure)
            assert first_detail["status"] == "succeeded" and first_detail["attempts"] == 2, first_detail
            assert dispatch(settings, "pinned-first")["triggerRunId"] == offer["run_id"]
            second = dispatch(settings, "active-second")
            connector("--once")
            second_detail = activity(origin, org, second["triggerRunId"], configure)
            assert second_detail["status"] == "succeeded", second_detail
            assert calls.read_text().splitlines() == ["Check first prod", "Check second prod"]
            assert revision_count() == 2
            assert catalog(origin, sibling["id"], sibling["token"]) is None
    print("PASS: authored trigger validation, permission boundaries, durable revision pin, and real launch recovery")


if __name__ == "__main__":
    if sys.argv[1] == "--provider":
        provider(sys.argv[2])
    else:
        with tempfile.TemporaryDirectory(prefix="pilsner-authored-trigger-") as temp:
            exercise(Path(sys.argv[1]).resolve(), Path(temp))
