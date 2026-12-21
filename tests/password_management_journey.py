#!/usr/bin/env python3
"""Exercise graphical password management against private loopback daemon fixtures."""
import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from uuid import uuid4

from daemon_password_journey import PasswordWire, ping
from hub_login_journey import check_no_secrets
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire

REQUEST = "daemon.auth.password.set.request"
RESPONSE = "daemon.auth.password.set.response"
NEVER = object()


def exercise(binary, root, sdk):
    home = root / "home"
    home.mkdir()
    foreign = root / "external"
    foreign.mkdir()
    external_file = foreign / "fixture-password"
    baseline = {
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }
    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8"}
    # The bearer subprotocol is an ASCII HTTP token. The rotated password
    # exercises the UTF-8 upper bound through hello without that subprotocol.
    first = uuid4().hex[:12]
    second = "\u00e9" * 128
    short = "\u00e9" * 5
    too_long = "\u00e9" * 129
    wrong, attempted, external = ("fixture-" + uuid4().hex for _ in range(3))
    inputs = [first, second, short, too_long, wrong, attempted, external, "sdk-password-fixture-"]
    config = home / "config.json"
    foreign_config = foreign / "config.json"

    def write_config(path, value):
        draft = path.with_suffix(".tmp")
        draft.write_text(json.dumps(value))
        draft.replace(path)

    write_config(config, baseline)
    write_config(foreign_config, {**baseline, "passwordFile": str(external_file)})
    external_file.write_text(external)

    def owner(endpoint, directory, *, management=True):
        token = (directory / "runtime/local-credential").read_text().strip()
        inputs.append(token)
        peer = Wire(endpoint["listen"], token, str(uuid4()))
        assert (peer.server_info["features"].get("daemonPasswordManagement") is True) == management
        return peer

    def request(peer, new, current=NEVER, *, rejected=None, visitors=None):
        request_id = str(uuid4())
        peer.send(REQUEST, requestId=request_id, password=new,
                  **({"currentPassword": current} if current is not NEVER else {}))
        reply = peer.receive("rpc_error" if rejected else RESPONSE, request_id, timeout=30)
        check_no_secrets(json.dumps(reply, ensure_ascii=False).encode(), inputs)
        assert reply["requestId"] == request_id
        if rejected:
            assert reply["requestType"] == REQUEST
            assert isinstance(reply["code"], str) and reply["code"]
            assert isinstance(reply["error"], str) and reply["error"]
            if isinstance(rejected, str):
                assert reply["code"] == rejected, ("Unexpected password RPC code", reply["code"])
        else:
            assert reply == {"requestId": request_id, "passwordConfigured": new is not None,
                             "disconnectedSessionCount": visitors}

    def verifier():
        serialized = config.read_bytes()
        check_no_secrets(serialized, inputs)
        settings = json.loads(serialized)
        assert "password" not in settings and "passwordFile" not in settings
        assert config.stat().st_mode & 0o077 == 0
        value = settings["passwordVerifier"]
        assert isinstance(value, str) and len(value) > 32
        return value

    with FixtureHost(binary, foreign, env) as daemon:
        endpoint = daemon.start()
        before = foreign_config.read_bytes()
        with owner(endpoint, foreign, management=False) as local, \
                PasswordWire(endpoint["listen"], external) as visitor:
            request(local, attempted, external, rejected="managed_by_env")
            request(local, None, external, rejected="managed_by_env")
            ping(local)
            ping(visitor)
        assert foreign_config.read_bytes() == before
        assert external_file.read_text() == external
    check_no_secrets(daemon.log.read_bytes(), inputs)

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        listen = endpoint["listen"]
        before = config.read_bytes()
        with owner(endpoint, home) as local:
            for invalid in (short, too_long):
                request(local, invalid, rejected="invalid_password")
            assert config.read_bytes() == before
            request(local, first, visitors=0)
            first_verifier = verifier()
            with ExitStack() as stack:
                plain = stack.enter_context(PasswordWire(listen, first))
                browser = stack.enter_context(PasswordWire(listen, first, protocol=True))
                request(plain, attempted, first, rejected="forbidden")
                request(browser, None, first, rejected="forbidden")
                for new in (second, None):
                    request(local, new, wrong, rejected="incorrect_password")
                assert verifier() == first_verifier
                ping(plain)
                ping(browser)
                request(local, second, visitors=2)
                plain.expect_closed()
                browser.expect_closed()
                ping(local)
            second_verifier = verifier()
            assert second_verifier != first_verifier
            with PasswordWire(listen, first, accepted=False):
                pass

            with PasswordWire(listen, second) as rotated:
                saved = json.loads(config.read_bytes())
                write_config(config, {**saved, "passwordVerifier": first_verifier})
                conflicting = config.read_bytes()
                request(local, attempted, second, rejected="config_conflict")
                assert config.read_bytes() == conflicting, "Conflict overwrote the on-disk credential"
                ping(rotated)
                ping(local)
                write_config(config, saved)

        endpoint = daemon.restart()
        listen = endpoint["listen"]
        assert verifier() == second_verifier
        with owner(endpoint, home) as local, PasswordWire(listen, second) as rotated:
            with PasswordWire(listen, first, accepted=False):
                pass
            request(local, None, visitors=1)
            rotated.expect_closed()
            ping(local)
            assert "passwordVerifier" not in json.loads(config.read_bytes())
            with PasswordWire(listen, second, accepted=False):
                pass
        endpoint = daemon.restart()
        assert "passwordVerifier" not in json.loads(config.read_bytes())
        with owner(endpoint, home) as local:
            ping(local)

        if sdk:
            node = shutil.which("node")
            assert node, "Pinned SDK qualification requires Node"
            token = (home / "runtime/local-credential").read_text().strip()
            subprocess.run([
                node, Path(__file__).with_name("password_management_codec.mjs"), *sdk,
                endpoint["listen"],
            ], env={**env, "PASSWORD_MANAGEMENT_FIXTURE_TOKEN": token}, check=True, timeout=180)
            assert "passwordVerifier" not in json.loads(config.read_bytes())

    check_no_secrets(daemon.log.read_bytes(), inputs)
    print("PASS: password management owner scope, bounds, rotation, clear, conflict, and restart")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-password-management-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
