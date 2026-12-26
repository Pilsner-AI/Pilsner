#!/usr/bin/env python3
"""Change a configured loopback relay from a direct owner settings socket."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from daemon_password_journey import PasswordWire
from mcp_fixture import FixtureHost
from pairing_offer_journey import OwnerWire, ask, empty, invitation, listen_to_relay


def exercise(binary, root):
    env = {"HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8", "PATH": os.defpath,
           "TOKIO_WORKER_THREADS": "2"}
    home = root / "owner"
    home.mkdir(mode=0o700)
    config = home / "config.json"
    password = home / "password"
    password.write_text("isolated-relay-settings-fixture")
    password.chmod(0o600)
    document = {"listen": "127.0.0.1:0", "passwordFile": str(password),
                "relayEnabled": False}
    relay = subprocess.Popen([binary.with_name("pilsner-relay"), "--listen", "127.0.0.1:0"],
                             cwd=root, env=env, stderr=subprocess.PIPE,
                             stdout=subprocess.DEVNULL, text=True)

    def cli(profile, *args, token=None, fails=False):
        reply = subprocess.run([binary, "--home", profile, "--json", *args], env=env, cwd=root,
                               input=token, capture_output=True, text=True, timeout=35)
        assert "pilsner-invite-v1." not in reply.stderr
        if fails:
            assert reply.returncode != 0, args[:2]
            return None
        assert reply.returncode == 0, (args[:2], reply.stderr)
        return json.loads(reply.stdout)

    def edit(wire, patch, error=None):
        request = str(uuid4())
        wire.send("set_daemon_config_request", requestId=request, config={"relay": patch})
        reply = wire.receive("rpc_error" if error else "set_daemon_config_response", request)
        if error:
            assert reply["code"] == error, reply
            return None
        assert relay_url not in json.dumps(reply)
        return reply["config"]["relay"]

    def owner(endpoint):
        token = (home / "runtime/local-credential").read_text()
        return OwnerWire(endpoint["listen"], token, client_type="cli")

    try:
        relay_url = "ws://" + listen_to_relay(relay)
        config.write_text(json.dumps(document))
        with FixtureHost(binary, home, env) as daemon:
            endpoint = daemon.start()
            with owner(endpoint) as wire:
                assert wire.server_info["features"]["relayConfig"] is True
                edit(wire, {"enabled": True}, "relay_not_configured")
                empty(ask(wire), None)
                assert not (home / "identities/links/owner.db").exists()

            config.write_text(json.dumps({**document, "relayUrl": relay_url}))
            with owner(endpoint) as wire:
                edit(wire, {"enabled": True}, "config_conflict")
            endpoint = daemon.restart()
            with PasswordWire(endpoint["listen"], password.read_text()) as other:
                edit(other, {"enabled": True}, "forbidden")
            with owner(endpoint) as wire:
                empty(ask(wire), None)
                edit(wire, {"enabled": True, "url": relay_url}, "invalid_request")
                assert edit(wire, {"enabled": True}) == {"enabled": True, "configured": True}
                token = invitation(ask(wire))
                assert json.loads(config.read_text()) == {**document, "relayUrl": relay_url, "relayEnabled": True}
                # The relay control lane may still be connecting when the settings reply arrives.
                time.sleep(0.5)
                viewer = root / "viewer"
                grant = cli(viewer, "host", "add", "-", "--name", "fixture-device", token=token)
                assert grant["scope"] == "observe" and grant["id"] == endpoint["serverId"]
                cli(root / "replay", "host", "add", "-", "--name", "replay", token=token, fails=True)
                device = cli(home, "host", "devices")[0]["id"]
                assert edit(wire, {"enabled": False}) == {"enabled": False, "configured": True}
                empty(ask(wire), None)
                assert json.loads(config.read_text())["relayUrl"] == relay_url
                cli(home, "host", "revoke", device)
                assert edit(wire, {"enabled": True}) == {"enabled": True, "configured": True}
                assert invitation(ask(wire)) != token
                assert json.loads((home / "runtime/endpoint.json").read_text()) == endpoint
                cli(viewer, "host", "status", grant["id"], fails=True)
                assert edit(wire, {"enabled": False}) == {"enabled": False, "configured": True}
            endpoint = daemon.restart()
            with owner(endpoint) as wire:
                empty(ask(wire), None)
    finally:
        if relay.poll() is None:
            relay.terminate()
            relay.wait(timeout=10)
        relay.stderr.close()
    print("PASS: local owner relay toggle, fresh invitation, Observe redemption, and durable revocation")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-relay-settings-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
