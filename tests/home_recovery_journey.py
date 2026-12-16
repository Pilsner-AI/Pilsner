#!/usr/bin/env python3
"""Restore a stopped disposable home and its Git repository from private archives."""
import json
import os
from pathlib import Path
import secrets
import stat
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from crash_journey import eventually
from mcp_fixture import FixtureHost


def exercise(binary, root):
    home, repo, viewer = (root / name for name in ("host", "repository", "viewer"))
    home.mkdir(mode=0o700)
    repo.mkdir(mode=0o700)
    env = {key: os.environ[key] for key in ("PATH", "TMPDIR", "LANG") if key in os.environ}
    env.update(HOME=str(root), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null")
    here = Path(__file__).resolve().parent

    def command(*args, data=None, fail=False, timeout=30):
        result = subprocess.run(args, env=env, input=data, capture_output=True, text=True, timeout=timeout)
        if fail:
            assert result.returncode != 0, args
            return result.stderr
        assert result.returncode == 0, (args, result.stderr)
        return result.stdout

    def cli(*args, at=home, data=None, fail=False):
        out = command(binary, "--home", at, "--json", *args, data=data, fail=fail)
        return out if fail else json.loads(out)

    def wire(kind, previous_token=None, **params):
        request = {"type": kind, "requestId": str(uuid4()), **params}
        payload = json.dumps({"request": request, "previousToken": previous_token})
        budget = 90 if kind == "workspace.create.request" else 30
        return json.loads(command("node", here / "home_recovery_wire.mjs", home, data=payload, timeout=budget))

    def automation(*args):
        return json.loads(command(binary.with_name("pilsner-automation"), "--home", home,
                                  "--cli", binary, *args))

    def git(*args, at=repo):
        return command("git", "-C", at, *args).strip()

    def pack(path, archive, *options):
        command("tar", *options, "-C", path, "-cpf", archive, ".")
        assert stat.S_IMODE(archive.stat().st_mode) == 0o600

    def unpack(archive, stage):
        stage.mkdir(mode=0o700)
        command("tar", "-C", stage, "-xpf", archive)

    git("init", "-q", "-b", "main")
    (repo / "tracked.txt").write_text("original checkout\n")
    (repo / "pilsner.json").write_text(json.dumps({
        "scripts": {"fixture": {"command": "/bin/true"}},
    }))
    git("add", ".")
    git("-c", "user.name=Recovery Fixture", "-c", "user.email=fixture@example.invalid",
        "commit", "-qm", "fixture project")

    relay_log = root / "relay.log"
    with relay_log.open("wb") as output:
        relay = subprocess.Popen([binary.with_name("pilsner-relay"), "--listen", "127.0.0.1:0"],
                                 stdout=output, stderr=output, env=env)
    daemon = FixtureHost(binary, home, env)
    try:
        def relay_ready():
            assert relay.poll() is None, relay_log.read_text()
            return relay_log.read_text().strip().split("listening on ")[-1]

        relay_address = eventually(relay_ready, lambda value: value.startswith("127.0.0.1:"))
        auth = home / "auth"
        auth.mkdir(mode=0o700)
        password = auth / "password"
        password.write_text(secrets.token_hex(24) + "\n")
        config = {
            "listen": "127.0.0.1:0",
            "relayUrl": "ws://" + relay_address,
            "passwordFile": str(password),
            "providers": {
                **{name: {"disabled": True} for name in ("claude", "copilot", "pi", "omp", "opencode")},
                "codex": {"command": sys.executable,
                          "args": ["-B", str(here / "crash_provider.py"), str(root)],
                          "probe": False},
            },
        }
        config_path = home / "config.json"
        config_path.write_text(json.dumps(config))
        server = daemon.start()
        credential = home / "runtime/local-credential"
        token_before = credential.read_bytes()
        create = ("--key", "recovery-workspace", "workspace", "create", str(repo))
        workspace = cli(*create)
        config["trustedWorkspaces"] = [workspace["id"]]
        config_path.write_text(json.dumps(config))
        cli("daemon", "reload")
        creation = {
            "idempotencyKey": "recovery-worktree",
            "source": {"kind": "worktree", "projectId": workspace["projectId"], "cwd": str(repo),
                       "action": "branch-off", "refName": "main", "branchName": "recover/check",
                       "worktreeSlug": "check"},
        }
        created = wire("workspace.create.request", **creation)
        assert created["error"] is None, created
        wtree = created["workspace"]
        tree = Path(wtree["workspaceDirectory"])
        assert tree.is_relative_to(home / "worktrees")
        (tree / "tracked.txt").write_text("uncommitted change\n")
        (tree / "untracked.txt").write_text("untracked work\n")
        (tree / "link").symlink_to("untracked.txt")
        tree_status = git("status", "--porcelain=v1", at=tree)

        invite = cli("host", "invite")["invitation"]
        link = cli("host", "pair", "--name", "fixture reader", at=viewer, data=invite)
        assert link["scope"] == "observe"
        assert cli("host", "status", link["id"], at=viewer)["serverId"] == server["serverId"]

        start = ("--key", "recovery-agent", "run", "--workspace", wtree["id"],
                 "--no-wait", "completed before backup")
        agent = cli(*start)["id"]
        assert cli("wait", agent)["status"] == "idle"
        initial = cli("agent", "inspect", agent)
        job = automation("heartbeat", "--seconds", "1", "--name", "Recovery side store",
                         "--prompt", "must stay paused", "--agent", agent, "--paused")
        assert not job["enabled"], job

        cli("send", agent, "hold during crash")
        events = lambda: cli("logs", agent)
        eventually(events, lambda rows: any(row["data"].get("text") == "durable partial reply" for row in rows))
        send = ("--key", "recovery-queued", "send", agent, "explicitly release after review")
        receipt = cli(*send)
        # Do not archive a process still finishing its WAL checkpoint.
        daemon.stop()
        provider_calls = root / "provider.jsonl"
        before = provider_calls.read_bytes()
        assert (home / "identities/links/owner.db").is_file()
        assert (home / "automation/schedules.db").is_file()

        database_backup = Path(cli("daemon", "backup")["path"])
        archive, repo_archive = root / "host.tar", root / "project.tar"
        pack(home, archive, "--exclude=./runtime")
        pack(repo, repo_archive)
        restored, restored_repo = root / "restored", root / "restored-project"
        unpack(archive, restored)
        unpack(repo_archive, restored_repo)
        assert not (restored / "runtime").exists()
        assert json.loads((restored / "config.json").read_text()) == config
        assert stat.S_IMODE((restored / "identities/links/owner.db").stat().st_mode) == 0o600
        # The source still exists at its original location. Neither restore may use it.
        original_git_link = (tree / ".git").read_bytes()
        relocated = cli("daemon", "run", at=restored, fail=True)
        assert "registered outside this home" in relocated, relocated
        assert wtree["id"] not in relocated and str(tree) not in relocated, relocated
        assert not (restored / "runtime/endpoint.json").exists()
        assert not (restored / "runtime/local-credential").exists()
        db_destination = root / "relocated-database"
        refused = cli("daemon", "restore", database_backup, at=db_destination, fail=True)
        assert wtree["id"] in refused and "registered outside this home" in refused, refused
        assert not list((db_destination / "data").iterdir())
        assert (tree / ".git").read_bytes() == original_git_link
        assert provider_calls.read_bytes() == before

        # The new directories replace the old locations while the source stays parked.
        home.rename(root / "parked-host")
        repo.rename(root / "parked-project")
        restored.rename(home)
        restored_repo.rename(repo)
        assert git("status", "--porcelain=v1", at=tree) == tree_status
        assert (tree / "link").is_symlink() and (tree / "link").read_text() == "untracked work\n"

        home.chmod(0o755)
        assert "must be private" in cli("daemon", "run", fail=True)
        assert not credential.exists()
        home.chmod(0o700)

        # A checkout parked at the same home does not keep other work offline.
        parked_tree = tree.with_name(".disposable-parked-checkout")
        tree.rename(parked_tree)
        try:
            readable = daemon.start()
            assert readable["serverId"] == server["serverId"]
            assert any(item["id"] == workspace["id"] for item in cli("workspace", "list"))
            assert "managed worktree or repository is missing" in daemon.log.read_text()
            assert wire("workspace_setup_status_request", workspaceId=wtree["id"])["error"]
            assert provider_calls.read_bytes() == before
        finally:
            daemon.stop()
            parked_tree.rename(tree)

        # Corrupt only the stopped copy, then put its fixture link back unchanged.
        restored_git_link = tree / ".git"
        saved_link = restored_git_link.read_bytes()
        wrong_link = saved_link.replace(os.fsencode(repo), os.fsencode(root / "parked-project"))
        assert wrong_link != saved_link
        restored_git_link.write_bytes(wrong_link)
        try:
            conflict = cli("daemon", "run", fail=True)
            assert "conflicting Git identity" in conflict, conflict
            assert wtree["id"] not in conflict and str(tree) not in conflict, conflict
            assert not (home / "runtime/endpoint.json").exists()
            assert restored_git_link.read_bytes() == wrong_link
            assert provider_calls.read_bytes() == before
        finally:
            restored_git_link.write_bytes(saved_link)

        restarted = daemon.start()
        assert restarted["serverId"] == server["serverId"]
        assert credential.read_bytes() != token_before
        assert stat.S_IMODE(credential.stat().st_mode) == 0o600
        assert wire("get_daemon_config_request", previous_token=token_before.decode()) == {
            "rejected": "incorrect_password",
        }
        assert workspace["id"] in {item["id"] for item in cli("workspace", "list")}
        assert cli(*create) == workspace
        assert cli(*start)["id"] == agent
        assert cli("agent", "inspect", agent)["sessionId"] == initial["sessionId"]
        assert [e["data"]["text"] for e in events() if e["kind"] == "user_message"] == [
            "completed before backup", "hold during crash",
        ]
        assert any(e["data"].get("text") == "durable partial reply" for e in events())
        assert wire("workspace_setup_status_request", workspaceId=wtree["id"])["snapshot"]["status"] == "completed"
        assert wire("workspace.create.request", **creation)["workspace"]["id"] == wtree["id"]
        action = ("script.start", json.dumps({"scriptName": "missing"}))
        assert "unknown workspace script" in cli("exec", workspace["id"], *action, fail=True)
        assert "requires a trusted source" in cli("exec", wtree["id"], *action, fail=True)
        assert not (home / "runtime/worker.json").exists()
        assert automation("inspect", job["id"]) == job
        assert cli("host", "status", link["id"], at=viewer)["serverId"] == server["serverId"]
        denied = cli("host", "send", link["id"], agent, "observer must not send", at=viewer, fail=True)
        assert "device scope does not permit this operation" in denied, denied

        def held():
            rows = cli("queue", "list", agent)
            assert [(row["id"], row["held"], row["prompt"]) for row in rows] == [
                (receipt["messageId"], True, send[-1]),
            ], rows

        held()
        assert cli(*send)["messageId"] == receipt["messageId"]
        held()
        deadline = time.monotonic() + 1.0
        while time.monotonic() < deadline:
            assert provider_calls.read_bytes() == before
            time.sleep(.05)
        cli("queue", "promote", agent, receipt["messageId"])
        assert cli("wait", agent)["status"] == "idle"
        assert not cli("queue", "list", agent)
        calls = [json.loads(row) for row in provider_calls.read_text().splitlines()]
        assert [call["prompt"] for call in calls if call["method"] == "turn/start"] == [
            "completed before backup", "hold during crash", send[-1],
        ]
        assert calls[-2]["method"] == "thread/resume", calls
    finally:
        try:
            daemon.stop()
        finally:
            relay.terminate()
            relay.wait(timeout=10)
    print("PASS: full-home archive restored host and paired identity, Git, trust/config, paused automation, history and held work.")


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 2 or not Path(sys.argv[1]).is_absolute():
        raise SystemExit("usage: python3 -B tests/home_recovery_journey.py /absolute/path/to/pilsner (assertions enabled)")
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-recovery-") as directory:
        exercise(Path(sys.argv[1]).resolve(), Path(directory).resolve())
