#!/usr/bin/env python3
"""Qualify scripted tunnel ownership with supervised loopback fixtures only."""
import argparse
import json
import os
from pathlib import Path
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire
from service_journey import eventually, local_body, stop_owned_worker

PROFILE = "preview"
SCRIPT = "web"
URL = "https://pilsner-script-fixture.trycloudflare.com"
RPC = "workspace.script.tunnel."
LIST = "tunnel.providers.list"
FAKE = """#!/usr/bin/python3
import json, os, pathlib, signal, sys
root = pathlib.Path(__file__).parent
with (root / "tunnel-spawns").open("a") as log:
    print(json.dumps({"pid": os.getpid(), "args": sys.argv[1:]}), file=log)
port = int((root / "expected-port").read_text())
assert sys.argv[1:] == ["tunnel", "--no-autoupdate", "--config", "/dev/null",
                       "--url", f"http://127.0.0.1:{port}"]
print("https://pilsner-script-fixture.trycloudflare.com", flush=True)
signal.pause()
"""


def exercise(binary, root, sdk):
    home = root / "home"
    home.mkdir()
    worker = home / "runtime/worker.json"
    fake = root / "synthetic-tunnel"
    fake.write_text(FAKE)
    fake.chmod(0o700)
    ledger = root / "tunnel-spawns"
    profiles_file = home / "data/tunnel-profiles.json"
    projects = [root / "owner", root / "neighbor"]
    fixture = Path(__file__).with_name("service_fixture.py").resolve()
    for project in projects:
        project.mkdir()
        (project / "desired").write_text("listen")
        command = "exec " + shlex.join([sys.executable, "-B", str(fixture), str(project)])
        command += ' "$PILSNER_WORKSPACE_ID"'
        (project / "paseo.json").write_text(json.dumps({
            "scripts": {SCRIPT: {"type": "service", "command": command}},
        }))
    config = {
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }
    config_file = home / "config.json"
    config_file.write_text(json.dumps(config))
    env = {
        "PATH": os.defpath, "HOME": str(home), "TMPDIR": str(root), "LANG": "C.UTF-8",
        "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
    }

    def cli(*args):
        proc = subprocess.run([binary, "--home", home, "--json", *args], env=env, cwd=root,
                              timeout=50, capture_output=True, text=True)
        assert proc.returncode == 0, (args, proc.stderr)
        return json.loads(proc.stdout)

    def spawns():
        return [json.loads(row) for row in ledger.read_text().splitlines()] if ledger.exists() else []

    def alive(pid):
        try:
            return os.fsencode(fake) in (Path("/proc") / str(pid) / "cmdline").read_bytes().split(b"\0")
        except FileNotFoundError:
            return False

    def reaped(pid):
        eventually("fake tunnel process reaped", lambda: alive(pid), lambda value: not value)

    def install(workspace, port, *, decoys=()):
        profiles_file.write_text(json.dumps({"version": 1, "enabled": True, "profiles": [{
            "id": PROFILE, "provider": "cloudflared", "binary": str(fake),
            "workspaceIds": [workspace], "localHost": "127.0.0.1", "localPort": port,
        }, *[{
            "id": name, "provider": "cloudflared", "binary": str(fake),
            "workspaceIds": [other_workspace], "localHost": "127.0.0.1", "localPort": other_port,
        } for name, other_workspace, other_port in decoys]]}))
        assert cli("daemon", "reload")["reloaded"]

    def providers(wire, expected, **selection):
        request_id = str(uuid4())
        wire.send(LIST + ".request", requestId=request_id, **selection)
        reply = wire.receive(LIST + ".response", request_id)
        assert reply["requestId"] == request_id
        assert [entry["id"] for entry in reply["providers"]] == expected, reply
        assert all(entry["availability"]["status"] == "available" for entry in reply["providers"])
        encoded = json.dumps(reply)
        for private in (str(root), "service_fixture.py", "synthetic-tunnel", "hidden-"):
            assert private not in encoded, "Profile discovery exposed internal configuration"

    def request(wire, action, workspace, *, script_name=SCRIPT, provider=PROFILE, failed=False,
                request_id=None):
        request_id = request_id or str(uuid4())
        fields = {"providerId": provider} if action == "open" else {}
        wire.send(RPC + action + ".request", requestId=request_id, workspaceId=workspace,
                  scriptName=script_name, **fields)
        reply = wire.receive(RPC + action + ".response", request_id, timeout=40)
        assert reply["requestId"] == request_id and reply["workspaceId"] == workspace, reply
        if failed:
            assert isinstance(reply["error"], str) and reply["error"], reply
            assert (reply.get("script") or {}).get("tunnel") is None, reply
            return reply
        assert reply["scriptName"] == script_name and reply["error"] is None, reply
        return reply["script"]

    try:
        with FixtureHost(binary, home, env) as host:
            endpoint = host.start()
            token = (home / "runtime/local-credential").read_text().strip()
            owner, neighbor = [cli("workspace", "create", path)["id"] for path in projects]
            config["trustedWorkspaces"] = [owner, neighbor]
            config_file.write_text(json.dumps(config))
            assert cli("daemon", "reload")["reloaded"]

            def wire(label):
                return Wire(endpoint["listen"], token, label)

            with wire("script-tunnel-unconfigured") as peer:
                assert peer.server_info["features"].get("workspaceScriptTunnels") is not True
                request(peer, "open", owner, failed=True)
                assert not spawns()

            first, other = [cli("script", "start", SCRIPT, "--workspace", workspace)
                            for workspace in (owner, neighbor)]
            port, wrong_port = first["port"], other["port"]
            assert port and wrong_port and port != wrong_port
            for service_port, workspace in [(port, owner), (wrong_port, neighbor)]:
                eventually("isolated script HTTP listener", lambda: local_body(service_port),
                           lambda value: value == workspace)
            (root / "expected-port").write_text(str(port))

            install(owner, wrong_port)
            with wire("script-tunnel-wrong-port") as peer:
                request(peer, "open", owner, failed=True)
                providers(peer, [])
                assert not spawns()

            install(owner, port, decoys=[
                ("hidden-owner-wrong-port", owner, wrong_port),
                ("hidden-neighbor-wrong-port", neighbor, port),
            ])
            with wire("script-tunnel-owner") as peer:
                assert peer.server_info["features"]["workspaceScriptTunnels"] is True
                assert peer.server_info["features"]["pilsnerScriptTunnelPicker"] is True
                providers(peer, [PROFILE])
                providers(peer, [PROFILE], workspaceId=owner, scriptName=SCRIPT)
                providers(peer, [], workspaceId=neighbor, scriptName=SCRIPT)
                providers(peer, [], workspaceId=owner, scriptName=SCRIPT.upper())
                request(peer, "open", neighbor, failed=True)
                request(peer, "open", owner, script_name=" web ", failed=True)
                request(peer, "open", owner, provider="not-configured", failed=True)
                assert not spawns()
                script = request(peer, "open", owner)
                tunnel = script["tunnel"]
                assert script["port"] == port and script["hostname"] == "127.0.0.1", script
                assert script["terminalId"] == first["terminalId"], script
                assert tunnel["providerId"] == PROFILE and tunnel["url"] == URL, tunnel
                assert tunnel["state"] == "ready" and tunnel["stability"] == "ephemeral", tunnel
                assert tunnel["exposureId"] and tunnel["error"] is None
                records = spawns()
                assert len(records) == 1 and alive(records[0]["pid"]), records
                assert request(peer, "open", owner)["tunnel"] == tunnel
                assert spawns() == records
                request(peer, "close", neighbor, failed=True)
                assert alive(records[0]["pid"])
                original_close = str(uuid4())
                closed = request(peer, "close", owner, request_id=original_close)
                assert closed["port"] == port and closed["lifecycle"] == "running", closed
                assert closed.get("tunnel") is None, closed
                reaped(records[0]["pid"])
                assert request(peer, "close", owner, request_id=original_close) == closed
                replacement = request(peer, "open", owner)["tunnel"]
                assert replacement["exposureId"] != tunnel["exposureId"]
                next_records = spawns()
                assert len(next_records) == 2 and alive(next_records[-1]["pid"]), next_records
                request(peer, "close", owner, request_id=original_close, failed=True)
                assert request(peer, "open", owner)["tunnel"] == replacement
                assert spawns() == next_records and alive(next_records[-1]["pid"])
                request(peer, "close", owner)
                reaped(next_records[-1]["pid"])
                assert local_body(port) == owner and local_body(wrong_port) == neighbor

            if sdk:
                node = shutil.which("node")
                assert node, "Pinned SDK qualification requires Node"
                count = len(spawns())
                subprocess.run([
                    node, Path(__file__).with_name("script_tunnel_codec.mjs"), *sdk,
                    endpoint["listen"], owner, neighbor, str(port), str(ledger),
                ], check=True, timeout=180, env={**env, "SCRIPT_TUNNEL_FIXTURE_CREDENTIAL": token})
                assert len(spawns()) == count + 2
                for record in spawns()[count:]:
                    reaped(record["pid"])

            with wire("script-tunnel-stop") as peer:
                count = len(spawns())
                request(peer, "open", owner)
                fresh = spawns()[count:]
                assert len(fresh) == 1 and alive(fresh[0]["pid"]), fresh
                assert cli("script", "stop", SCRIPT, "--workspace", owner)["lifecycle"] == "stopped"
                reaped(fresh[0]["pid"])
                eventually("script listener stopped", lambda: local_body(port), lambda value: value is None)
                request(peer, "open", owner, failed=True)
                providers(peer, [])
                providers(peer, [], workspaceId=owner, scriptName=SCRIPT)
                assert len(spawns()) == count + 1
                assert local_body(wrong_port) == neighbor
                assert cli("script", "stop", SCRIPT, "--workspace", neighbor)["lifecycle"] == "stopped"
    finally:
        stop_owned_worker(worker)
        for record in spawns():
            if alive(record["pid"]):
                os.kill(record["pid"], signal.SIGTERM)
    print("PASS: exact script tunnel targeting, profile discovery, refusal, scoped replay, close and script stop")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-script-tunnel-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
