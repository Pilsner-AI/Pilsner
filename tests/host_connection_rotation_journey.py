#!/usr/bin/env python3
"""Rotate a pinned local registration using exclusively synthetic loopback relays."""
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost
from pairing_offer_journey import listen_to_relay


def exercise(binary, root):
    env = {"HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8", "PATH": os.defpath,
           "TOKIO_WORKER_THREADS": "2"}
    host, other, viewer = [root / name for name in ("owner", "other", "viewer")]
    relays = []

    def relay():
        process = subprocess.Popen([binary.with_name("pilsner-relay"), "--listen", "127.0.0.1:0"],
                                   cwd=root, env=env, stderr=subprocess.PIPE,
                                   stdout=subprocess.DEVNULL, text=True)
        relays.append(process)
        return "ws://" + listen_to_relay(process)

    def configure(home, url):
        home.mkdir(mode=0o700, exist_ok=True)
        (home / "config.json").write_text(json.dumps({"listen": "127.0.0.1:0", "relayUrl": url}))

    def cli(home, *args, token=None, fail=None, extra=None):
        reply = subprocess.run([binary, "--home", home, "--json", *args], cwd=root,
                               env={**env, **(extra or {})}, input=token or "", text=True,
                               capture_output=True, timeout=35)
        assert "pilsner-invite-v1." not in reply.stderr
        if fail:
            assert reply.returncode != 0 and fail in reply.stderr and not reply.stdout, args[:3]
            return None
        assert reply.returncode == 0, (args[:3], reply.stderr)
        return json.loads(reply.stdout)

    def issue(home, scope):
        return cli(home, "daemon", "pair", "--scope", scope)["invitation"]

    try:
        initial, alternate = relay(), relay()
        configure(host, initial)
        configure(other, initial)
        with FixtureHost(binary, host, env) as daemon, FixtureHost(binary, other, env) as stranger:
            endpoint = daemon.start()
            other_id = stranger.start()["serverId"]
            saved = cli(viewer, "host", "add", "-", "--name", "original", "--label", "Keeper",
                        "--meta", "purpose=rotation", token=issue(host, "observe"))
            server = saved["id"]

            def rotate(token, **kwargs):
                return cli(viewer, "host", "update", server, "--connection", "-", "--name",
                           "replacement", token=token, **kwargs)

            cli(viewer, "host", "update", server, "--connection", initial, "--name", "replacement",
                fail="standard input")
            rotate(issue(other, "observe"), fail="different host")
            assert cli(other, "host", "devices") == []
            wrong_scope = issue(host, "interact")
            rotate(wrong_scope, fail="invitation was rejected")
            assert len(cli(host, "host", "devices")) == 1
            # The scope check must happen before the mismatched invitation is redeemed.
            cli(root / "interact-viewer", "host", "add", "-", "--name", "authorized",
                token=wrong_scope)
            assert cli(viewer, "host", "inspect", server) == saved
            cli(viewer, "host", "disable", server)
            replacement = issue(host, "observe")
            rotate(replacement, fail="disabled")
            cli(viewer, "host", "enable", server)
            rotate(replacement, fail="outside an agent", extra={"PILSNER_AGENT_ID": "agt_fixture"})
            updated = rotate(replacement)
            assert updated["device_id"] != saved["device_id"]
            assert updated == {**saved, "device_id": updated["device_id"]}
            rotate(replacement, fail="invitation was rejected")
            cli(host, "host", "revoke", saved["device_id"])
            assert cli(viewer, "host", "status", server)["serverId"] == endpoint["serverId"]

            # Clone only the disposable host's database identity, without its link key.
            replacement_host = root / "replacement-key"
            configure(replacement_host, alternate)
            with FixtureHost(binary, replacement_host, env) as replacement_daemon:
                replacement_daemon.start()
                replacement_daemon.stop()
                (replacement_host / "identities/links").rename(replacement_host / "old-fixture-keys")
                with sqlite3.connect(replacement_host / "data/pilsner.db") as db:
                    db.execute("UPDATE host SET id = ?", (server,))
                assert replacement_daemon.start()["serverId"] == server
                rotate(issue(replacement_host, "observe"), fail="different pinned host key")
                assert cli(replacement_host, "host", "devices") == []

            configure(host, alternate)
            assert daemon.restart()["serverId"] == server
            rotate(issue(host, "observe"), fail="different pinned relay endpoint")
            assert cli(viewer, "host", "inspect", server) == updated

            def replace(token, **kwargs):
                return cli(viewer, "host", "update", server, "--connection", "-", "--name",
                           "new-destination", "--replace-identity", token=token, **kwargs)

            cli(viewer, "host", "update", server, "--replace-identity", fail="--connection")
            replace(issue(host, "observe"), fail="different host ID")
            replace(issue(other, "interact"), fail="invitation was rejected")
            assert cli(other, "host", "devices") == []
            assert cli(viewer, "host", "inspect", server) == updated

            cli(viewer, "host", "add", "-", "--name", "collision", token=issue(other, "observe"))
            incoming = issue(other, "observe")
            replace(incoming, fail="already registered")
            assert len(cli(other, "host", "devices")) == 1
            cli(viewer, "host", "rm", other_id)
            cli(viewer, "host", "disable", server)
            replace(incoming, fail="disabled")
            cli(viewer, "host", "enable", server)
            replace(incoming, fail="outside an agent", extra={"PILSNER_AGENT_ID": "agt_fixture"})
            moved = replace(incoming)
            assert moved == {**saved, "id": other_id, "device_id": moved["device_id"]}
            assert moved["device_id"] != updated["device_id"]
            cli(viewer, "host", "inspect", server, fail="unknown registered host")
            assert cli(viewer, "host", "inspect", other_id) == moved
            assert cli(viewer, "host", "status", other_id)["serverId"] == other_id
            assert len(cli(other, "host", "devices")) == 2
    finally:
        for process in relays:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=10)
            process.stderr.close()
    print("PASS: one-time rotation preserves the host pin, relay, scope, label and metadata")
    print("PASS: explicit identity replacement preserves scope and rejects collisions before redemption")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-link-rotation-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
