#!/usr/bin/env python3
"""Exercise owner-only graphical invitations with a disposable loopback relay."""
import argparse
from base64 import urlsafe_b64encode
from contextlib import closing
from hashlib import sha256
import json
import os
from pathlib import Path
import selectors
import shutil
import sqlite3
import subprocess
import tempfile
import time
from uuid import uuid4

from daemon_password_journey import PasswordWire
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

FEATURE = "pilsnerPairingInvitations"
RELAY_FINGERPRINT = "pilsnerPairingRelayFingerprint"
REQUEST = "daemon.get_pairing_offer.request"
RESPONSE = "daemon.get_pairing_offer.response"
TOKEN_PREFIX = "pilsner-invite-v1."
UNAVAILABLE = "Pairing invitation unavailable."


class OwnerWire(Wire):
    def __init__(self, listen, token, *, client_type="browser"):
        self.client_type = client_type
        super().__init__(listen, token, str(uuid4()))

    def _send_json(self, frame):
        if frame["type"] == "hello":
            frame["clientType"] = self.client_type
        super()._send_json(frame)


class PasswordOfferWire(PasswordWire):
    def _read(self, deadline):
        frame = super()._read(deadline)
        message = frame.get("message", {})
        if message.get("type") == "status" and message.get("payload", {}).get("status") == "server_info":
            self.server_info = message["payload"]
        return frame


def ask(wire, **extra):
    request = str(uuid4())
    wire.send(REQUEST, requestId=request, **extra)
    payload = wire.receive(RESPONSE, request, timeout=15)
    assert payload["requestId"] == request, "Invitation response did not correlate"
    assert payload["qr"] is None, "Daemon should leave QR generation to the client"
    return payload


def empty(payload, error):
    assert payload["url"] == "" and payload["relayEnabled"] is False
    assert payload.get("error") == error


def invitation(payload):
    assert payload["relayEnabled"] is True and payload.get("error") is None
    token = payload["url"]
    assert token.startswith(TOKEN_PREFIX), "Expected the Pilsner CLI token format"
    return token


def schema_invites(home):
    path = home / "identities/links/owner.db"
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        return db.execute("SELECT scope,expires FROM invites ORDER BY expires").fetchall()


def listen_to_relay(process):
    with selectors.DefaultSelector() as selector:
        selector.register(process.stderr, selectors.EVENT_READ)
        assert selector.select(timeout=15), "Relay did not bind"
    address = process.stderr.readline().strip().split()[-1]
    assert address.startswith("127.0.0.1:"), "Expected a local disposable relay"
    return address


def onboard_relay(binary, root, env, relay_address):
    home = root / "onboard-home"
    config = home / "config.json"
    endpoint = home / "runtime/endpoint.json"

    def cli(*args, error=None, code=None):
        reply = subprocess.run(
            [binary, "--home", home, "--json", *args], cwd=root, env=env,
            capture_output=True, text=True, timeout=45, stdin=subprocess.DEVNULL,
        )
        assert TOKEN_PREFIX not in reply.stdout + reply.stderr
        if code is not None or error is not None:
            assert reply.returncode != 0 and not reply.stdout, reply
            if code is not None:
                assert json.loads(reply.stderr)["error"]["code"] == code, reply
            if error is not None:
                assert error in reply.stderr, reply
            return
        assert reply.returncode == 0 and not reply.stderr, reply
        return json.loads(reply.stdout)

    cli("onboard", "--relay", code="ONBOARD_RELAY_URL_REQUIRED")
    assert not config.exists() and not endpoint.exists()
    cli("onboard", "--relay", "--no-relay", error="cannot be used with")
    assert not config.exists() and not endpoint.exists()
    document = {
        "listen": "127.0.0.1:0",
        "relayUrl": "ws://" + relay_address,
        "trustedWorkspaces": [],
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("codex", "claude", "copilot", "omp", "opencode", "pi")},
    }
    config.write_text(json.dumps(document))
    try:
        first = cli("onboard", "--no-relay")
        assert first["action"] == "started" and "pairCommand" not in first
        assert json.loads(config.read_text()) == {**document, "relayEnabled": False}
        assert cli("onboard", "--no-relay")["pid"] == first["pid"]
        assert not (home / "identities/links/owner.db").exists()
        before = config.read_bytes()
        cli("daemon", "pair", "--relay", "--scope", "observe", error="disabled in config.json")
        cli("onboard", "--relay", code="ONBOARD_RELAY_RESTART_REQUIRED")
        assert config.read_bytes() == before

        edited = cli("daemon", "config", "set", "relayEnabled", "true")
        assert edited["restartRequired"] and not edited["applied"]
        assert "relayEnabled" in cli("daemon", "reload", "--format", "json")["restartRequiredPaths"]
        cli("daemon", "pair", "--relay", "--scope", "observe", error="restart the local daemon")
        assert not (home / "identities/links/owner.db").exists()
        cli("daemon", "stop")
        config.write_bytes(before)

        onboard = cli("onboard", "--relay")
        assert onboard["action"] == "started"
        assert onboard["pairCommand"] == [
            "pilsner", "--home", str(home), "daemon", "pair", "--relay", "--scope", "observe",
        ]
        assert json.loads(config.read_text()) == {**document, "relayEnabled": True}
        current = config.read_bytes()
        assert cli("onboard", "--relay") == {**onboard, "action": "already_running"}
        cli("onboard", "--no-relay", code="ONBOARD_RELAY_RESTART_REQUIRED")
        assert config.read_bytes() == current and schema_invites(home) == []

        config.write_text(json.dumps({**document, "relayUrl": document["relayUrl"] + "/alternate"}))
        cli("daemon", "pair", "--relay", "--scope", "observe", error="restart the local daemon")
        cli("onboard", "--relay", code="ONBOARD_RELAY_RESTART_REQUIRED")
        assert schema_invites(home) == []
        config.write_bytes(current)
        cli("daemon", "stop")

        assert cli("onboard", "--no-relay")["action"] == "started"
        assert json.loads(config.read_text()) == {**document, "relayEnabled": False}
        assert cli("onboard")["action"] == "already_running"
        credential = (home / "runtime/local-credential").read_text().strip()
        with OwnerWire(json.loads(endpoint.read_text())["listen"], credential) as owner:
            assert owner.server_info[RELAY_FINGERPRINT] is None
            empty(ask(owner), None)
        cli("daemon", "pair", "--relay", "--scope", "observe", error="disabled in config.json")
        cli("host", "invite", error="enable a configured relayUrl")
        assert schema_invites(home) == []
    finally:
        if endpoint.exists():
            cli("daemon", "stop")
    print("PASS: onboarding toggles the saved relay without erasing its URL or creating invitations")


def exercise(binary, root, sdk):
    home = root / "home"
    home.mkdir(mode=0o700)
    password = "fixture-pass-" + uuid4().hex
    password_file = home / "password"
    password_file.write_text(password)
    local = home / "config.json"
    config = {"listen": "127.0.0.1:0", "passwordFile": str(password_file),
              "providers": {name: {"disabled": True, "probe": False}
                            for name in ("codex", "claude", "copilot", "omp", "opencode", "pi")}}
    local.write_text(json.dumps(config))
    env = {"HOME": str(home), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8"}

    def cli(profile, *args, token=None, fail=False):
        reply = subprocess.run([binary, "--home", profile, "--json", *args], cwd=root, env=env,
                               input=token, capture_output=True, text=True, timeout=30)
        assert TOKEN_PREFIX not in reply.stderr, "CLI leaked an invitation token"
        if fail:
            assert reply.returncode != 0 and TOKEN_PREFIX not in reply.stdout
            return None
        assert reply.returncode == 0, "Fixture CLI command failed: " + str(args[:2])
        return json.loads(reply.stdout)

    def credential():
        return (home / "runtime/local-credential").read_text().strip()

    relay = subprocess.Popen([binary.with_name("pilsner-relay"), "--listen", "127.0.0.1:0"],
                             env=env, cwd=root, stderr=subprocess.PIPE,
                             stdout=subprocess.DEVNULL, text=True)
    try:
        relay_address = listen_to_relay(relay)
        with FixtureHost(binary, home, env) as daemon:
            endpoint = daemon.start()
            with OwnerWire(endpoint["listen"], credential()) as owner:
                assert owner.server_info["features"].get(FEATURE) is True
                assert owner.server_info[RELAY_FINGERPRINT] is None
                empty(ask(owner), None)
                assert not (home / "identities/links/owner.db").exists()

            # Relay configuration is restart-bound; the RPC must not enable it.
            config["relayUrl"] = "ws://" + relay_address
            local.write_text(json.dumps(config))
            save = local.read_bytes()
            cli(home, "daemon", "reload")
            with OwnerWire(endpoint["listen"], credential()) as owner:
                assert owner.server_info[RELAY_FINGERPRINT] is None
                empty(ask(owner), None)
            assert local.read_bytes() == save and not (home / "identities/links/owner.db").exists()

            endpoint = daemon.restart()
            assert schema_invites(home) == []
            with PasswordOfferWire(endpoint["listen"], password) as other:
                assert FEATURE not in other.server_info["features"]
                assert RELAY_FINGERPRINT not in other.server_info
                empty(ask(other), UNAVAILABLE)
            with OwnerWire(endpoint["listen"], credential(), client_type="cli") as cli_owner:
                assert cli_owner.server_info["features"].get(FEATURE) is True
                digest = sha256((config["relayUrl"] + "/ws").encode()).digest()
                expected = urlsafe_b64encode(digest).decode().rstrip("=")
                assert cli_owner.server_info[RELAY_FINGERPRINT] == expected
                assert relay_address not in json.dumps(cli_owner.server_info)
                empty(ask(cli_owner, scope="interact"), UNAVAILABLE)
                assert schema_invites(home) == []
                owner_token = invitation(ask(cli_owner))
                correlation = str(uuid4())
                cli_owner.send("pilsner.request", requestId=correlation, action="desktop.ticket", args={})
                ticket = cli_owner.receive("pilsner.response", correlation)["result"]["ticket"]
            before = int(time.time())
            with OwnerWire(endpoint["listen"], ticket) as desktop:
                assert desktop.server_info["features"].get(FEATURE) is True
                assert RELAY_FINGERPRINT not in desktop.server_info
                token = invitation(ask(desktop))
            ssh = subprocess.run(
                [binary, "--home", home, "ssh-stdio"], cwd=root, env=env,
                capture_output=True, input=b"", timeout=15, check=True,
            )
            length = int.from_bytes(ssh.stdout[:4], "big")
            bridge = json.loads(ssh.stdout[4:4 + length])
            assert bridge["type"] == "pilsner.ssh.ready"
            assert RELAY_FINGERPRINT not in bridge["serverInfo"]
            invites = schema_invites(home)
            assert len(invites) == 2
            scope, expiration = invites[-1]
            assert scope == "observe" and before + 600 <= expiration <= int(time.time()) + 600
            assert token != owner_token, "Separate requests must issue separate invitations"
            result = cli(root / "viewer", "host", "add", "-", "--name", "viewer", token=token)
            owner_view = cli(root / "owner-view", "host", "add", "-", "--name", "owner-view", token=owner_token)
            assert owner_view["scope"] == "observe" and owner_view["id"] == endpoint["serverId"]
            assert result["scope"] == "observe" and result["id"] == endpoint["serverId"]
            assert cli(root / "viewer", "host", "status", result["id"])["serverId"] == endpoint["serverId"]
            cli(root / "replay", "host", "add", "-", "--name", "replay", token=token, fail=True)
            assert schema_invites(home) == []

            if sdk:
                node = shutil.which("node")
                assert node, "Pinned SDK verification requires Node"
                subprocess.run([node, Path(__file__).with_name("pairing_offer_codec.mjs"),
                                *sdk, endpoint["listen"], binary, root],
                               env=env | {"PAIRING_FIXTURE_CREDENTIAL": credential()},
                               cwd=root, check=True, timeout=180)
                assert schema_invites(home) == []

            # Even a local connection to a remotely bound listener cannot issue an offer.
            config.update({"listen": "0.0.0.0:0", "allowRemote": True})
            local.write_text(json.dumps(config))
            endpoint = daemon.restart()
            loopback = "127.0.0.1:" + endpoint["listen"].rsplit(":", 1)[1]
            with OwnerWire(loopback, credential()) as exposed:
                assert FEATURE not in exposed.server_info["features"]
                assert RELAY_FINGERPRINT not in exposed.server_info
                empty(ask(exposed), UNAVAILABLE)
            assert schema_invites(home) == []
        assert TOKEN_PREFIX not in (home / "fixture.log").read_text(), "Daemon leaked an invitation token"
        onboard_relay(binary, root, env, relay_address)
    finally:
        if relay.poll() is None:
            relay.terminate()
            try:
                relay.wait(timeout=5)
            except subprocess.TimeoutExpired:
                relay.kill()
                relay.wait(timeout=5)
        relay.stderr.close()
    print("PASS: owner and desktop pairing, no automatic relay, Observe redemption, and replay rejection")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-pairing-offer-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(),
                 [path.resolve(strict=True) for path in args.sdk] if args.sdk else None)
