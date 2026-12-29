#!/usr/bin/env python3
"""Run a composer journey against a disposable, loopback-only Rust host."""

import argparse
import json
import os
from pathlib import Path
import secrets
import signal
import subprocess
import sys
import tempfile
import urllib.request

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests"))
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("scratch", type=Path)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    assert binary.name == "pilsner" and binary.is_file(), "Expected the built Rust CLI"
    for companion in ("pilsner-terminal-worker", "pilsner-automation"):
        assert binary.with_name(companion).is_file(), f"Missing {companion} beside the CLI"
    scratch = args.scratch.resolve(strict=True)
    command = args.command
    if command[:1] == ["--"]:
        command = command[1:]

    def interrupt(signum, _frame):
        raise SystemExit(128 + signum)

    signal.signal(signal.SIGTERM, interrupt)
    signal.signal(signal.SIGINT, interrupt)
    with tempfile.TemporaryDirectory(prefix="composer-host-", dir=scratch) as directory:
        root = Path(directory).resolve()
        home, user, checkout = (root / name for name in ("daemon", "user", "workspace"))
        for entry in (home, user, checkout, root / "tmp"):
            entry.mkdir(mode=0o700)
        match = checkout / "packages" / "app"
        match.mkdir(parents=True)
        (match / "README.md").write_text("Synthetic file for composer autocomplete.\n")
        fixture = {
            "mock": {
                "adapter": "mock", "probe": False,
                "models": [{"id": "e2e-fast-stream", "label": "Fixture", "isDefault": True}],
                "defaultModel": "e2e-fast-stream",
            },
            **{name: {"disabled": True, "probe": False} for name in (
                "claude", "codex", "copilot", "muse", "omp", "opencode", "pi",
            )},
        }
        password = secrets.token_hex(20)
        password_file = root / "password"
        password_file.touch(mode=0o600)
        password_file.write_text(password + "\n")
        (home / "config.json").write_text(json.dumps({
            "listen": "127.0.0.1:0", "relayEnabled": False, "providers": fixture,
            "passwordFile": str(password_file),
        }))
        env = {
            "HOME": str(user), "TMPDIR": str(root / "tmp"),
            "PATH": "/usr/bin:/bin", "LANG": "C",
            "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
            "XDG_CONFIG_HOME": str(user / "config"), "XDG_CACHE_HOME": str(user / "cache"),
            "XDG_DATA_HOME": str(user / "data"),
        }

        def cli(*args):
            result = subprocess.run(
                [binary, "--home", home, "--json", *args], cwd=checkout,
                env=env, capture_output=True, text=True, timeout=30,
            )
            if result.returncode:
                raise RuntimeError(f"Fixture CLI {args[0]} failed: {result.stderr}")
            return json.loads(result.stdout)

        with FixtureHost(binary, home, env) as host:
            info = host.start()
            endpoint = info["listen"]
            assert endpoint.startswith("127.0.0.1:"), "Fixture listener is not loopback"
            port = int(endpoint.rsplit(":", 1)[1])
            assert 0 < port < 65536 and port != 6767
            with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(
                f"http://{endpoint}/healthz", timeout=10,
            ) as response:
                assert response.status == 200
            workspace = cli("workspace", "create", str(checkout), "--name", "Composer fixture")
            agent = cli("run", "Composer keyboard fixture", "--provider", "mock",
                        "--model", "e2e-fast-stream", "--workspace", workspace["id"])
            assert cli("wait", agent["id"])["status"] == "idle"
            catalog = cli("provider", "list", "--workspace", workspace["id"])
            enabled = [p["provider"] for p in catalog["providers"] if p["enabled"]]
            assert enabled == ["mock"], f"Unexpected fixture providers: {enabled}"
            with Wire(endpoint, None, "ios-composer-fixture",
                      auth={"kind": "password", "password": password}) as phone:
                assert phone.server_info["serverId"] == info["serverId"]
                for agent_id in (agent["id"], "fixture-draft"):
                    request = f"commands-{agent_id}"
                    phone.send("list_commands_request", requestId=request, agentId=agent_id,
                               draftConfig={"provider": "mock", "cwd": str(checkout)})
                    commands = phone.receive("list_commands_response", request)
                    assert [row["name"] for row in commands["commands"]] == ["mock"]
            print("PASS: password-authenticated loopback host, mock chat and draft commands, and idle agent", flush=True)
            if command:
                subprocess.run(command, check=True, env={
                    **os.environ,
                    "PILSNER_COMPOSER_KEYBOARD_SERVER_ID": info["serverId"],
                    "PILSNER_COMPOSER_KEYBOARD_WORKSPACE_ID": workspace["id"],
                    "PILSNER_COMPOSER_KEYBOARD_AGENT_ID": agent["id"],
                    "PILSNER_COMPOSER_KEYBOARD_FIXTURE_DIR": str(checkout),
                    "PILSNER_COMPOSER_KEYBOARD_FIXTURE_PORT": str(port),
                    "PILSNER_COMPOSER_KEYBOARD_PASSWORD_FILE": str(password_file),
                    "PILSNER_COMPOSER_KEYBOARD_FIXTURE_PROVIDER": "mock",
                })


if __name__ == "__main__":
    main()
