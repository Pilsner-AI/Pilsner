#!/usr/bin/env python3
"""Exercise detached graphical creation and recovery using a gated local setup."""
from contextlib import ExitStack
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


REQUEST = "workspace.create.request"
RESPONSE = "workspace.create.response"
UPDATE = "workspace.create.update"


def eventually(check, *, seconds=20):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        result = check()
        if result:
            return result
        time.sleep(0.025)
    raise AssertionError("Fixture condition did not become true")


def setup(root):
    path = Path.cwd()
    branch = subprocess.run(["git", "symbolic-ref", "--short", "HEAD"], cwd=path,
                            capture_output=True, check=True, text=True, timeout=10).stdout.strip()
    assert branch in {"fixture-detach", "fixture-interrupt"}, branch
    parent = os.getppid()
    with (root / f"{branch}.attempts").open("a") as log:
        print(path, file=log, flush=True)
    until = time.monotonic() + 90
    while time.monotonic() < until:
        if os.getppid() != parent:
            (root / f"{branch}.abandoned").touch()
            return 1
        if (root / f"{branch}.release").exists():
            (root / f"{branch}.finished").touch()
            return 0
        time.sleep(0.025)
    raise AssertionError("Fixture setup was never released")


def exercise(binary, root):
    home, repo = root / "home", root / "repo"
    home.mkdir(mode=0o700)
    repo.mkdir()
    config = home / "config.json"
    provider_log = root / "provider.jsonl"
    provider = Path(__file__).resolve().parents[1] / "crates/providers/tests/provider_fixture.py"
    settings = {
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {"command": sys.executable, "args": ["-B", str(provider), "codex"],
                      "env": {"CODEX_CONTROLS_LOG": str(provider_log)}, "probe": False},
        },
    }
    config.write_text(json.dumps(settings))
    env = {
        "HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
        "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
    }

    def git(*args):
        return subprocess.run(["git", *args], env=env, cwd=repo, capture_output=True,
                              check=True, text=True, timeout=15).stdout

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args], env=env, cwd=repo,
                                capture_output=True, text=True, timeout=30)
        assert result.returncode == 0, (args, result.stderr)
        return json.loads(result.stdout)

    git("init", "-q", "-b", "main")
    command = "exec " + shlex.join([sys.executable, "-B", str(Path(__file__).resolve()),
                                   "--setup", str(root)])
    (repo / "pilsner.json").write_text(json.dumps({"worktree": {"setup": command}}))
    git("add", "pilsner.json")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "seed")

    def attempts(branch):
        file = root / f"{branch}.attempts"
        return file.read_text().splitlines() if file.exists() else []

    def turns():
        if not provider_log.exists():
            return []
        rows = (json.loads(line) for line in provider_log.read_text().splitlines())
        return [row["params"]["input"][0]["text"] for row in rows if row["method"] == "turn/start"]

    def connect(endpoint):
        credential = (home / "runtime/local-credential").read_text().strip()
        peer = Wire(endpoint["listen"], credential, str(uuid4()))
        assert peer.server_info["features"]["creationLifecycle"] is True
        return peer

    def send(peer, fields, *, observe):
        correlation = str(uuid4())
        peer.send(REQUEST, requestId=correlation, subscribe=observe, **fields)
        return correlation

    def subscribe(peer, key, *, observe):
        request = str(uuid4())
        peer._send_json({"type": "session", "message": {
            "type": "creation.subscribe.request", "requestId": request,
            "kind": "workspace", "idempotencyKey": key, "subscribe": observe,
        }})
        response = peer.receive("creation.subscribe.response", request, timeout=15)
        assert response["error"] is None and bool(response.get("subscriptionId")) is observe, response
        return response

    def update(peer, fields, subscription=None):
        snapshot = peer.receive(UPDATE, timeout=20)
        assert snapshot.get("subscriptionId") == subscription, snapshot
        assert snapshot["kind"] == "workspace", snapshot
        assert snapshot["idempotencyKey"] == fields["idempotencyKey"], snapshot
        assert snapshot["workspaceId"] == fields["workspaceId"], snapshot
        assert snapshot["agentId"] == fields["agent"]["agentId"], snapshot
        return snapshot

    def accepted(peer, fields, subscription=None):
        snapshot = update(peer, fields, subscription)
        assert snapshot["revision"] == 0 and snapshot["phase"] == "accepted", snapshot
        assert snapshot["error"] is None, snapshot
        return snapshot

    def fields(branch, project_id, prompt):
        return {
            "idempotencyKey": branch,
            "workspaceId": "wks_" + uuid4().hex[:16],
            "source": {"kind": "worktree", "projectId": project_id,
                       "action": "branch-off", "baseBranch": "main", "branchName": branch,
                       "worktreeSlug": branch},
            "agent": {"agentId": str(uuid4()), "config": {"provider": "codex"},
                      "clientMessageId": str(uuid4()), "initialPrompt": prompt},
        }

    def crash(host, endpoint):
        child = host.child
        assert child.pid == endpoint["pid"] == json.loads(host.endpoint.read_text())["pid"]
        child.kill()
        assert child.wait(timeout=20) < 0
        host.child = None
        # The foreground fixture expects a clear socket discovery file on start.
        # Removing this stale endpoint does not modify either creation journal.
        host.endpoint.unlink(missing_ok=True)

    prompt = "Dispatch this initial prompt exactly once after creator exit"
    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        source = cli("workspace", "create", repo)
        settings["trustedWorkspaces"] = [source["id"]]
        config.write_text(json.dumps(settings))
        cli("daemon", "reload")
        done = fields("fixture-detach", source["projectId"], prompt)
        interrupted = fields("fixture-interrupt", source["projectId"], "Never dispatch this prompt")

        with ExitStack() as stack:
            observer = stack.enter_context(connect(endpoint))
            duplicate = stack.enter_context(connect(endpoint))
            selected = subscribe(observer, done["idempotencyKey"], observe=True)
            assert selected["snapshot"] is None
            with connect(endpoint) as creator:
                send(creator, done, observe=True)
                accepted(creator, done)
                eventually(lambda: attempts("fixture-detach"))
            accepted(observer, done, selected["subscriptionId"])
            duplicate_id = send(duplicate, done, observe=True)
            accepted(duplicate, done)
            assert len(attempts("fixture-detach")) == 1 and turns() == []
            (root / "fixture-detach.release").touch()

            phases = [update(observer, done, selected["subscriptionId"])
                      for _ in range(4)]
            assert [row["phase"] for row in phases] == [
                "workspace_ready", "agent_ready", "prompt_started", "completed",
            ], phases
            assert [row["revision"] for row in phases] == [1, 2, 3, 4], phases
            completed = dict(phases[-1])
            completed.pop("subscriptionId")
            replay = duplicate.receive(RESPONSE, duplicate_id, timeout=20)
            assert replay["error"] is None and replay["creation"] == completed, replay
            assert replay["workspace"]["id"] == done["workspaceId"]
            assert replay["agent"]["id"] == done["agent"]["agentId"]
        assert (root / "fixture-detach.finished").exists()
        eventually(lambda: turns() == [prompt])

        with connect(endpoint) as observer, connect(endpoint) as duplicate:
            selected = subscribe(observer, interrupted["idempotencyKey"], observe=True)
            with connect(endpoint) as creator:
                send(creator, interrupted, observe=True)
                accepted(creator, interrupted)
                eventually(lambda: attempts("fixture-interrupt"))
            accepted(observer, interrupted, selected["subscriptionId"])
            send(duplicate, interrupted, observe=True)
            accepted(duplicate, interrupted)
            assert len(attempts("fixture-interrupt")) == 1 and turns() == [prompt]
            crash(host, endpoint)
        eventually((root / "fixture-interrupt.abandoned").exists)
        (root / "fixture-interrupt.release").touch()
        endpoint = host.start()

        with connect(endpoint) as control:
            snapshot = subscribe(control, interrupted["idempotencyKey"], observe=False)["snapshot"]
            assert snapshot["phase"] == "failed" and snapshot["outcomeUnknown"] is True, snapshot
            assert snapshot["failedStage"] == "workspace" and snapshot["revision"] == 1, snapshot
            assert snapshot["workspaceId"] == interrupted["workspaceId"], snapshot
            replay = control.receive(RESPONSE, send(control, interrupted, observe=False), timeout=20)
            assert replay["creation"] == snapshot and replay["error"], replay
            assert subscribe(control, done["idempotencyKey"], observe=False)["snapshot"] == completed

        assert {row["id"] for row in cli("workspace", "list")} == {source["id"], done["workspaceId"]}
        assert [row["id"] for row in cli("agent", "list")] == [done["agent"]["agentId"]]
        assert len(attempts("fixture-detach")) == len(attempts("fixture-interrupt")) == 1
        branches = git("worktree", "list", "--porcelain").splitlines()
        assert branches.count("branch refs/heads/fixture-detach") == 1
        assert branches.count("branch refs/heads/fixture-interrupt") <= 1
        assert not (root / "fixture-interrupt.finished").exists() and turns() == [prompt]
    print("PASS: detached creation, in-flight duplicate, exact prompt, and interrupted receipt recovery")


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--setup":
        sys.exit(setup(Path(sys.argv[2])))
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-creation-disconnect-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
