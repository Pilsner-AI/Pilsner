#!/usr/bin/env python3
"""Qualify graphical exposure ownership with a synthetic tunnel executable."""
import argparse
from contextlib import ExitStack
from datetime import datetime
import json
import os
from pathlib import Path
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
from uuid import uuid4

from daemon_password_journey import PasswordWire
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire
from service_journey import eventually, local_body, stop_owned_worker

LIST = "tunnel.exposures.list"
OPEN = "tunnel.exposure.open"
CLOSE = "tunnel.exposure.close"
CHANGE = "tunnel.exposure.changed"
RELEASE = "subscription.release"
FEATURE = "tunnelExposures"
HOST = "127.0.0.1"
PROFILE = "fixture-preview"
URL = "https://pilsner-exposure-fixture.trycloudflare.com"
FAKE = """#!/usr/bin/python3
import json, os, pathlib, signal, sys
root = pathlib.Path(__file__).parent
target = sys.argv[-1]
ports = json.loads((root / "ports.json").read_text())
assert sys.argv[1:-1] == ["tunnel", "--no-autoupdate", "--config", "/dev/null", "--url"]
assert target in [f"http://127.0.0.1:{port}" for port in ports]
with (root / "spawns").open("a") as log:
    print(json.dumps({"pid": os.getpid(), "target": target}), file=log)
print("https://pilsner-exposure-fixture.trycloudflare.com", flush=True)
signal.pause()
"""


def exchange(wire, method, *, failure=False, request_id=None, **fields):
    request_id = request_id or str(uuid4())
    wire.send(method + ".request", requestId=request_id, **fields)
    kind = "rpc_error" if failure else method + ".response"
    body = wire.receive(kind, request_id, timeout=20)
    assert body["requestId"] == request_id, body
    if failure:
        assert body["requestType"] == method + ".request" and body["error"], body
    return body


def watch(wire, expected=()):
    reply = exchange(wire, LIST, observe=True)
    assert {row["id"] for row in reply["exposures"]} == set(expected), reply
    assert reply["subscriptionId"], reply
    return reply["subscriptionId"]


def ls(wire, expected=()):
    reply = exchange(wire, LIST, observe=False)
    assert "subscriptionId" not in reply, reply
    assert {row["id"] for row in reply["exposures"]} == set(expected), reply
    return reply["exposures"]


def release(wire, subscription):
    return exchange(wire, RELEASE, subscriptionId=subscription)


def quiet(wire):
    request = str(uuid4())
    wire.send("ping", requestId=request)
    wire.receive("pong", request, timeout=20, reject_unexpected=(CHANGE,))


def changed(wire, subscription, exposure_id, state):
    for _ in range(5):
        reply = wire.receive(CHANGE, timeout=20)
        exposure = reply["exposure"]
        assert reply["subscriptionId"] == subscription and exposure["id"] == exposure_id, reply
        if exposure["state"] == state:
            return exposure
        assert state == "ready" and exposure["state"] == "connecting", reply
    raise AssertionError(f"Missing exposure state {state}")


def examine(exposure, provider, port, state, **presentation):
    assert exposure["providerId"] == provider and exposure["state"] == state, exposure
    assert exposure["target"] == {"host": HOST, "port": port, **presentation}, exposure
    assert exposure["error"] is None and exposure["detail"] is None, exposure
    assert exposure["url"] == (URL if state == "ready" else None), exposure
    assert exposure["stability"] == ("ephemeral" if state == "ready" else None), exposure
    assert all(datetime.fromisoformat(exposure[key]).tzinfo for key in ("createdAt", "updatedAt")), exposure


def exercise(binary, root, sdk):
    home, checkout = root / "home", root / "checkout"
    home.mkdir()
    checkout.mkdir()
    other, untrusted_path = root / "other", root / "untrusted"
    other.mkdir()
    untrusted_path.mkdir()
    worker = home / "runtime/worker.json"
    fake = root / "synthetic-tunnel"
    fake.write_text(FAKE)
    fake.chmod(0o700)
    ledger = root / "spawns"
    password = "fixture-pass-" + uuid4().hex
    secret = home / "password"
    secret.write_text(password)
    config = {"listen": "127.0.0.1:0", "passwordFile": str(secret),
              "providers": {name: {"disabled": True, "probe": False}
                            for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")}}
    config_path = home / "config.json"
    config_path.write_text(json.dumps(config))
    profile_path = home / "data/tunnel-profiles.json"
    provider = Path(__file__).with_name("service_fixture.py").resolve()
    (checkout / "desired").write_text("listen")
    script = "exec " + shlex.join([sys.executable, "-B", str(provider), str(checkout)])
    script += ' "$PILSNER_WORKSPACE_ID"'
    (checkout / "paseo.json").write_text(json.dumps({"scripts": {
        "web": {"type": "service", "command": script},
    }}))
    env = {"PATH": os.defpath, "HOME": str(home), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}

    def cli(*args, fail=False):
        result = subprocess.run([binary, "--home", home, "--json", *args], env=env, cwd=root,
                                timeout=30, text=True, capture_output=True)
        assert (result.returncode != 0) == fail, (args, result.stderr)
        return None if fail else json.loads(result.stdout)

    def spawns():
        return [json.loads(row) for row in ledger.read_text().splitlines()] if ledger.exists() else []

    def alive(pid):
        cmdline = Path("/proc") / str(pid) / "cmdline"
        try:
            return os.fsencode(fake) in cmdline.read_bytes().split(b"\0")
        except FileNotFoundError:
            return False

    def reaped(pid):
        eventually("fake exposure child reaped", lambda: alive(pid), lambda result: not result)

    def profile(name, port, *workspaces):
        return {"id": name, "provider": "cloudflared", "binary": str(fake),
                "workspaceIds": list(workspaces), "localHost": HOST, "localPort": port}

    def install(*profiles):
        profile_path.write_text(json.dumps({"version": 1, "enabled": True, "profiles": profiles}))
        assert cli("daemon", "reload")["reloaded"]

    def script_request(wire, action, **extra):
        return exchange(wire, "workspace.script.tunnel." + action, workspaceId=owner,
                        scriptName="web", **extra)

    def manual(action, *, fail=False):
        return cli("exec", owner, "tunnel." + action, json.dumps({"profile": PROFILE}), fail=fail)

    try:
        with FixtureHost(binary, home, env) as daemon:
            endpoint = daemon.start()
            owner, neighbor, untrusted = [cli("workspace", "create", path)["id"]
                                          for path in (checkout, other, untrusted_path)]
            config["trustedWorkspaces"] = [owner, neighbor]
            config_path.write_text(json.dumps(config))
            cli("daemon", "reload")

            def credential():
                return (home / "runtime/local-credential").read_text().strip()

            def connect():
                return Wire(endpoint["listen"], credential(), str(uuid4()))

            with connect() as control:
                assert control.server_info["features"].get(FEATURE) is not True
                ls(control)
                exchange(control, OPEN, providerId=PROFILE, host=HOST, port=3000, failure=True)

            service = cli("script", "start", "web", "--workspace", owner)
            port = service["port"]
            eventually("synthetic service listening", lambda: local_body(port), lambda value: value == owner)
            with socket.create_server((HOST, 0)) as spare:
                setup_port = spare.getsockname()[1]
            (root / "ports.json").write_text(json.dumps([port, setup_port]))
            approved = profile(PROFILE, port, owner)
            install(approved, profile("ambiguous", port, owner, neighbor),
                    profile("private", setup_port, untrusted),
                    profile("archive", setup_port, neighbor))
            with connect() as control:
                exchange(control, OPEN, providerId="ambiguous", host=HOST, port=port, failure=True)
                assert not spawns()
            cli("workspace", "archive", neighbor)

            with ExitStack() as connections:
                control, observer, second, idle = [connections.enter_context(connect()) for _ in range(4)]
                assert control.server_info["features"][FEATURE] is True
                with PasswordWire(endpoint["listen"], password) as denied:
                    exchange(denied, LIST, observe=True, failure=True)
                    exchange(denied, OPEN, providerId=PROFILE, host=HOST, port=port, failure=True)
                    exchange(denied, CLOSE, exposureId="exp_denied", failure=True)
                for provider_id, host, target_port in (
                    (PROFILE, "localhost", port), (PROFILE, "127.0.0.2", port),
                    (PROFILE, "::1", port), (PROFILE, HOST, setup_port),
                    ("unconfigured", HOST, port), ("ambiguous", HOST, port),
                    ("private", HOST, setup_port), ("archive", HOST, setup_port),
                ):
                    exchange(control, OPEN, providerId=provider_id, host=host, port=target_port, failure=True)
                assert spawns() == []

                obsolete = watch(observer)
                current = watch(observer)
                other_sub = watch(second)
                assert len({obsolete, current, other_sub}) == 3
                release(idle, current)
                release(observer, obsolete)
                ls(idle)
                presentation = {"label": "Fixture preview", "slug": "preview"}
                fields = {"providerId": PROFILE, "host": HOST, "port": port,
                          "id": "caller-chosen", **presentation}
                connecting = exchange(control, OPEN, **fields)["exposure"]
                first = connecting["id"]
                assert first.startswith("exp_") and first != fields["id"]
                examine(connecting, PROFILE, port, "connecting", **presentation)
                ready = changed(observer, current, first, "ready")
                assert changed(second, other_sub, first, "ready") == ready
                examine(ready, PROFILE, port, "ready", **presentation)
                assert ls(control, [first]) == [ready]
                quiet(idle)
                exchange(control, OPEN, **fields, failure=True)
                manual("open", fail=True)
                manual("close", fail=True)
                assert script_request(control, "open", providerId=PROFILE)["error"]
                assert len(spawns()) == 1
                assert ls(control, [first]) == [ready]

                release(observer, current)
                close_id = str(uuid4())
                assert exchange(control, CLOSE, request_id=close_id, exposureId=first)["closed"] is True
                changed(second, other_sub, first, "closed")
                quiet(observer)
                reaped(spawns()[0]["pid"])
                replacement = exchange(control, OPEN, **fields)["exposure"]["id"]
                assert replacement != first
                changed(second, other_sub, replacement, "ready")
                assert exchange(control, CLOSE, request_id=close_id, exposureId=first)["closed"] is False
                assert ls(control, [replacement])[0]["id"] == replacement

                # Replacing the configuration retires the original subscription as well as its exposures.
                install(approved)
                reaped(spawns()[-1]["pid"])
                ls(control)
                assert exchange(control, CLOSE, exposureId=replacement)["closed"] is False
                fresh = watch(observer)
                third = exchange(control, OPEN, **fields)["exposure"]["id"]
                changed(observer, fresh, third, "ready")
                with connect() as disposable:
                    watch(disposable, [third])
                assert ls(control, [third])[0]["id"] == third
                quiet(second)
                assert exchange(idle, CLOSE, exposureId=third)["closed"] is True
                changed(observer, fresh, third, "closed")
                reaped(spawns()[-1]["pid"])

                script_tunnel = script_request(control, "open", providerId=PROFILE)["script"]["tunnel"]
                ls(control)
                assert exchange(control, CLOSE, exposureId=script_tunnel["exposureId"])["closed"] is False
                exchange(control, OPEN, **fields, failure=True)
                assert alive(spawns()[-1]["pid"])
                assert script_request(control, "close")["error"] is None
                reaped(spawns()[-1]["pid"])
                assert manual("open")["status"] == "ready"
                ls(control)
                exchange(control, OPEN, **fields, failure=True)
                assert alive(spawns()[-1]["pid"])
                assert manual("close")["closed"]
                reaped(spawns()[-1]["pid"])
                assert local_body(port) == owner

            if sdk:
                node = shutil.which("node")
                assert node, "Pinned codec verification requires Node"
                count = len(spawns())
                subprocess.run([node, Path(__file__).with_name("tunnel_exposure_codec.mjs"), *sdk,
                                endpoint["listen"], PROFILE, str(port)],
                               env=env | {"EXPOSURE_FIXTURE_CREDENTIAL": credential()},
                               cwd=root, check=True, timeout=180)
                assert len(spawns()) == count + 2
                for record in spawns()[count:]:
                    reaped(record["pid"])

            assert cli("script", "stop", "web", "--workspace", owner)["lifecycle"] == "stopped"
            config.update({"listen": "0.0.0.0:0", "allowRemote": True})
            config_path.write_text(json.dumps(config))
            remote = daemon.restart()
            loopback = HOST + ":" + remote["listen"].rsplit(":", 1)[1]
            with Wire(loopback, credential(), str(uuid4())) as exposed:
                assert exposed.server_info["features"].get(FEATURE) is not True
                exchange(exposed, LIST, observe=True, failure=True)
                exchange(exposed, OPEN, providerId=PROFILE, host=HOST, port=port, failure=True)
    finally:
        stop_owned_worker(worker)
        for record in spawns():
            if alive(record["pid"]):
                os.kill(record["pid"], signal.SIGTERM)
    print("PASS: exposure target and trust, owned observations, reload and stale close, script/manual isolation")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-exposure-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(),
                 [arg.resolve(strict=True) for arg in args.sdk] if args.sdk else None)
