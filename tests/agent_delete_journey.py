#!/usr/bin/env python3
"""Exercise local single and bulk agent deletion through the CLI and graphical wire."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from uuid import uuid4

from daemon_password_journey import PasswordWire
from hub_login_journey import check_no_secrets
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire
from service_journey import eventually


def exercise(binary, root, sdk=None):
    home, checkout, other = (root / name for name in ("home", "checkout", "other"))
    for directory in (home, checkout, other):
        directory.mkdir(mode=0o700)
    tracked = checkout / "fixture.txt"
    tracked.write_text("Synthetic workspace contents\n")
    unrelated = other / "unrelated.txt"
    unrelated.write_text("Unrelated checkout contents\n")
    files = {file: file.read_bytes() for file in (tracked, unrelated)}
    password = "fixture-delete-" + uuid4().hex
    credentials = [password]
    password_file = home / "password"
    password_file.touch(mode=0o600)
    password_file.write_text(password)
    lifecycle = Path(__file__).resolve().with_name("agent_lifecycle_cli_journey.py")
    config = home / "config.json"
    config.touch(mode=0o600)
    config.write_text(json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(password_file),
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {
                "command": sys.executable, "probe": False,
                "args": ["-B", str(lifecycle), "--provider", str(root)],
            },
        },
    }))
    env = {
        "HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
        "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
    }

    def cli(*words, fail=False, scope=None, profile=None):
        out = subprocess.run(
            [binary, "--home", profile or home, "--json", *words],
            cwd=checkout, env=env | (scope or {}),
            stdin=subprocess.DEVNULL, capture_output=True, timeout=30,
        )
        check_no_secrets(out.stdout + out.stderr, credentials)
        if fail:
            assert out.returncode != 0 and not out.stdout and out.stderr, f"Expected refusal for {words!r}"
            return out.stderr.decode("utf-8")
        assert out.returncode == 0 and not out.stderr, f"Unexpected CLI outcome for {words!r}"
        return json.loads(out.stdout)

    def rpc(method, args, *, key=None, **options):
        flags = ("--key", key) if key else ()
        return cli(*flags, "rpc", method, json.dumps(args), **options)

    def delete(selector, key, **options):
        return cli("--key", key, "agent", "delete", selector, **options)

    def receipt(ident):
        return {"deletedCount": 1, "agentIds": [ident]}

    def ids():
        return {row["id"] for archived in (True, False)
                for row in rpc("agent.list", {"archived": archived})}

    def agent(ident):
        return rpc("agent.get", {"id": ident})

    def reject_wire(wire, selector, request_id):
        wire.send("delete_agent_request", agentId=selector, requestId=request_id)
        payload = wire.receive("rpc_error", request_id, timeout=10)
        assert payload["requestId"] == request_id, "Uncorrelated delete refusal"
        check_no_secrets(json.dumps(payload).encode(), credentials)

    def connect(endpoint):
        token = (home / "runtime/local-credential").read_text().strip()
        credentials.append(token)
        return Wire(endpoint["listen"], token, str(uuid4()))

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        first = cli("workspace", "create", checkout, "--name", "Deletion fixture")["id"]
        second = cli("workspace", "create", other, "--name", "Unrelated fixture")["id"]

        create_args = {"workspaceId": first, "provider": "codex", "title": "Archived fixture"}
        archived = rpc("agent.create", create_args, key="fixture-before-delete")["id"]
        idle = rpc("agent.create", {**create_args, "title": "Idle fixture"})["id"]
        graphical = rpc("agent.create", {**create_args, "title": "Graphical fixture"})["id"]
        peer = rpc("agent.create", {**create_args, "workspaceId": second, "title": "Unchanged"})["id"]
        active = rpc("agent.create", {**create_args, "title": "Running fixture",
                                      "prompt": "Hold the synthetic turn"})["id"]
        eventually("synthetic turn was started", (root / f"{active}.starts").exists, bool)
        eventually("active state published", lambda: agent(active)["status"], lambda state: state == "running")
        cli("agent", "archive", archived)
        assert agent(archived)["archived"] is True
        assert agent(idle)["status"] == "idle"
        clean_peer = agent(peer)
        initial = ids()
        assert {archived, idle, graphical, peer, active} <= initial

        assert "ambiguous" in delete("agt_", "ambiguous", fail=True)
        delete("unregistered-fixture", "not-found", fail=True)
        delete(" ", "empty-selector", fail=True)
        for binding, value in (("PILSNER_AGENT_ID", archived), ("PILSNER_WORKSPACE_ID", first)):
            scope = {binding: value, "PILSNER_AGENT_SERVER_ID": endpoint["serverId"]}
            delete(archived, "scoped-" + binding, scope=scope, fail=True)
            rpc("agent.delete", {"id": archived}, key="raw-" + binding, scope=scope, fail=True)

        remote = f'ws://{endpoint["listen"]}/ws'
        cli("--host", remote, "agent", "delete", idle, fail=True,
            scope={"PILSNER_PASSWORD": password})
        cli("--host", remote, "rpc", "agent.delete", json.dumps({"id": idle}), fail=True,
            scope={"PILSNER_PASSWORD": password})
        with PasswordWire(endpoint["listen"], password) as foreign:
            reject_wire(foreign, graphical, "password-denied")
        delete(active, "running-refused", fail=True)
        assert agent(active)["status"] == "running"
        assert not (root / f"{active}.interrupts").exists(), "Delete interrupted a running turn"
        assert ids() == initial, "A refused request changed inventory"

        launch = {"PILSNER_AGENT_ID": idle, "PILSNER_WORKSPACE_ID": first}
        job = cli("heartbeat", "create", "Never dispatch this fixture", "--cron", "0 5 1 1 *",
                  "--name", "Deletion guard", "--expires-in", "8h", scope=launch)
        delete(idle, "heartbeat-bound", fail=True)
        assert agent(idle)["id"] == idle
        cli("heartbeat", "delete", job["id"], scope=launch)

        before = archived[:-8]
        assert delete(before, "archive-delete") == receipt(archived)
        assert delete(before, "archive-delete") == receipt(archived)
        assert rpc("agent.delete", {"id": idle}, key="idle-delete") == receipt(idle)
        assert rpc("agent.delete", {"id": idle}, key="idle-delete") == receipt(idle)
        delete(peer, "archive-delete", fail=True)

        with connect(endpoint) as watcher, connect(endpoint) as wire:
            watcher.send("fetch_agents_request", requestId="inventory", scope="active", sync={}, subscribe={})
            page = watcher.receive("fetch_agents_response", "inventory")
            assert graphical in {row["agent"]["id"] for row in page["entries"]}
            sync = page["sync"]
            reject_wire(wire, "unknown-agent", "unknown-owner-lookup")
            reject_wire(wire, graphical[:-8], "graphical-needs-exact-id")
            wire.send("delete_agent_request", agentId=graphical, requestId="bad-key", idempotencyKey=False)
            assert wire.receive("rpc_error", "bad-key")["code"] == "agent_delete_failed"
            wire.send("pilsner.request", action="agent.delete", args={"id": graphical}, requestId="unkeyed")
            assert "operation key" in wire.receive("error", "unkeyed")["message"]
            wire.send("delete_agent_request", agentId=graphical, requestId="graphical-delete")
            result = wire.receive("agent_deleted", "graphical-delete", timeout=10)
            assert result.get("agentId") == graphical and result.get("requestId") == "graphical-delete"
            change = watcher.receive("agent_update", timeout=10)
            assert change["kind"] == "remove" and change["agentId"] == graphical
            assert change["seq"] > sync["headSeq"] and change["generation"] == sync["generation"]
        with connect(endpoint) as resumed:
            cursor = {"generation": sync["generation"], "afterSeq": sync["headSeq"]}
            resumed.send("fetch_agents_request", requestId="reconcile", scope="active", sync=cursor)
            reconciled = resumed.receive("fetch_agents_response", "reconcile")["sync"]
            assert reconciled["mode"] == "changes"
            assert reconciled["removals"] == [{"id": graphical, "seq": change["seq"]}]

        rpc("agent.create", create_args, key="fixture-before-delete", fail=True)
        assert ids() == {peer, active}
        assert agent(peer) == clean_peer
        for file, body in files.items():
            assert file.read_bytes() == body, "Agent deletion changed a checkout file"

        cli("agent", "stop", active)
        eventually("synthetic turn stopped", lambda: agent(active)["status"], lambda state: state != "running")
        assert delete(active, "now-inactive") == receipt(active)
        endpoint = host.restart()
        assert delete(before, "archive-delete") == receipt(archived)
        assert rpc("agent.delete", {"id": idle}, key="idle-delete") == receipt(idle)
        rpc("agent.create", create_args, key="fixture-before-delete", fail=True)
        assert ids() == {peer}
        assert agent(peer) == clean_peer
        for file, body in files.items():
            assert file.read_bytes() == body, "Checkout data did not survive deletion and restart"
        if sdk:
            node = shutil.which("node")
            assert node, "Node required for the pinned SDK checks"
            agents = [rpc("agent.create", {**create_args, "title": title})["id"]
                      for title in ("SDK release fixture", "SDK main fixture")]
            credential = (home / "runtime/local-credential").read_text().strip()
            credentials.append(credential)
            subprocess.run(
                [node, Path(__file__).with_name("agent_delete_codec.mjs"), *sdk,
                 endpoint["listen"], *agents],
                env={**env, "DELETE_FIXTURE_CREDENTIAL": credential}, check=True, timeout=180,
            )
            assert ids() == {peer}
            assert agent(peer) == clean_peer

        nested = checkout / "nested"
        nested.mkdir()
        sibling = root / "checkout-sibling"
        sibling.mkdir()
        nested_workspace = cli("workspace", "create", nested, "--name", "Nested deletion fixture")["id"]
        sibling_workspace = cli("workspace", "create", sibling, "--name", "Sibling fixture")["id"]
        first_bulk = rpc("agent.create", {**create_args, "title": "Archived bulk fixture"})["id"]
        nested_bulk = rpc("agent.create", {**create_args, "workspaceId": nested_workspace,
                                         "title": "Nested bulk fixture"})["id"]
        sibling_agent = rpc("agent.create", {**create_args, "workspaceId": sibling_workspace,
                                            "title": "Unaffected sibling"})["id"]
        bulk_active = rpc("agent.create", {**create_args, "title": "Active bulk fixture",
                                           "prompt": "Hold another synthetic turn"})["id"]
        eventually("bulk turn started", (root / f"{bulk_active}.starts").exists, bool)
        eventually("bulk turn is running", lambda: agent(bulk_active)["status"],
                   lambda state: state == "running")
        cli("agent", "archive", first_bulk)
        before_bulk = ids()
        for bad in ((), ("--all", "--cwd", "."), ("--all", peer),
                    ("--confirm", str(uuid4()), "--cwd", "."), ("--confirm", "../outside")):
            cli("agent", "delete", *bad, fail=True)
        cli("--key", "unsafe-key", "agent", "delete", "--all", fail=True)
        cli("agent", "delete", "--all", fail=True, scope={"PILSNER_AGENT_ID": peer})
        cli("--host", f'ws://{endpoint["listen"]}/ws', "agent", "delete", "--all", fail=True,
            scope={"PILSNER_PASSWORD": password})
        assert ids() == before_bulk

        preview = cli("agent", "delete", "--cwd", "./nested/..")
        token = preview["confirmation"]
        assert preview["selectedCount"] == 3 and token
        rows = {row["id"]: row for row in preview["agents"]}
        assert set(rows) == {first_bulk, nested_bulk, bulk_active}, "Exact directory and descendant scope"
        assert rows[first_bulk]["title"] == "Archived bulk fixture"
        assert rows[bulk_active]["status"] == "running"
        assert ids() == before_bulk, "A preview is read-only for agents"

        # Resolve symlinks before parent traversal: link/.. is the sibling
        # directory, not the lexical checkout parent.
        (sibling / "child").mkdir()
        (checkout / "link").symlink_to(sibling / "child", target_is_directory=True)
        resolved = cli("agent", "delete", "--cwd", "link/..")
        assert {row["id"] for row in resolved["agents"]} == {sibling_agent}
        for invalid in ("missing/..", str(tracked)):
            refusal = json.loads(cli("agent", "delete", "--cwd", invalid, fail=True))
            assert refusal["error"]["code"] == "INVALID_DELETE_DIRECTORY"

        plan = home / "data" / f"agent-delete-{token}.json"
        saved = plan.read_bytes()
        # Swapping in a valid target must not make the old confirmation delete it.
        plan.write_text(json.dumps({**json.loads(saved), "agentIds": [peer]}, separators=(",", ":")))
        changed = json.loads(cli("agent", "delete", "--confirm", token, fail=True))
        assert changed["error"]["code"] == "INVALID_DELETE_CONFIRMATION"
        plan.write_bytes(saved)
        assert ids() == before_bulk

        foreign_home = root / "foreign-home"
        foreign_home.mkdir(mode=0o700)
        (foreign_home / "config.json").write_bytes(config.read_bytes())
        with FixtureHost(binary, foreign_home, env) as foreign_host:
            foreign_endpoint = foreign_host.start()
            assert foreign_endpoint["serverId"] != endpoint["serverId"]
            (foreign_home / "data" / plan.name).write_bytes(saved)
            wrong_host = json.loads(cli(
                "agent", "delete", "--confirm", token, fail=True, profile=foreign_home,
            ))
            assert wrong_host["error"]["code"] == "DELETE_HOST_CHANGED"

        later = rpc("agent.create", {**create_args, "title": "Created after the preview"})["id"]
        partial = json.loads(cli("agent", "delete", "--confirm", token, fail=True))
        assert partial["error"]["code"] == "BULK_DELETE_INCOMPLETE"
        assert partial["deletedCount"] == 2 and set(partial["agentIds"]) == {first_bulk, nested_bulk}
        assert partial["failures"] == [{"id": bulk_active, "code": "DELETE_AGENT_FAILED"}]
        assert agent(bulk_active)["status"] == "running"
        assert not (root / f"{bulk_active}.interrupts").exists(), "Bulk delete interrupted the turn"
        assert ids() == {peer, sibling_agent, bulk_active, later}

        cli("agent", "stop", bulk_active)
        eventually("bulk turn stopped", lambda: agent(bulk_active)["status"],
                   lambda state: state != "running")
        host.restart()
        completed = {"deletedCount": 3, "agentIds": sorted((first_bulk, nested_bulk, bulk_active))}
        assert cli("agent", "delete", "--confirm", token) == completed
        assert cli("agent", "delete", "--confirm", token) == completed
        assert ids() == {peer, sibling_agent, later}, "Replay must not reselect the directory"
        assert agent(peer) == clean_peer

        stale = rpc("agent.create", {**create_args, "workspaceId": nested_workspace,
                                     "title": "Old nested agent"})["id"]
        stale_token = cli("agent", "delete", "--cwd", "nested")["confirmation"]
        assert delete(stale, "stale-exact-id") == receipt(stale)
        replacement = rpc("agent.create", {**create_args, "workspaceId": nested_workspace,
                                           "title": "Old nested agent"})["id"]
        stale_result = json.loads(cli("agent", "delete", "--confirm", stale_token, fail=True))
        assert stale_result["deletedCount"] == 0
        assert stale_result["failures"] == [{"id": stale, "code": "DELETE_AGENT_FAILED"}]
        assert ids() == {peer, sibling_agent, later, replacement}

        all_targets = cli("agent", "delete", "--all")
        assert all_targets["selectedCount"] == 4
        assert {row["id"] for row in all_targets["agents"]} == {peer, sibling_agent, later, replacement}
        assert cli("agent", "delete", "--confirm", all_targets["confirmation"]) == {
            "deletedCount": 4, "agentIds": sorted((peer, sibling_agent, later, replacement)),
        }
        assert cli("agent", "delete", "--all") == {
            "selectedCount": 0, "agents": [], "confirmation": None,
        }
        assert ids() == set()
        for file, body in files.items():
            assert file.read_bytes() == body, "Bulk deletion changed a checkout file"

    check_no_secrets(host.log.read_bytes(), credentials)
    print("PASS: local single and bulk deletion, frozen previews, active refusal, partial reports, and restart replay")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", type=Path, nargs=3)
    args = parser.parse_args()
    if not __debug__ or not sys.platform.startswith("linux") or not args.binary.is_absolute():
        parser.error("Linux, Python assertions and an absolute Pilsner binary path are required")
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-agent-delete-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
