#!/usr/bin/env python3
"""Register and remove native ACP recipes without invoking any provider."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import uuid4

from daemon_password_journey import PasswordWire
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


def exercise(binary, root):
    home, commands = root / "home", root / "bin"
    home.mkdir(mode=0o700)
    commands.mkdir()
    marker = root / "provider-ran"
    password = home / "password"
    password.write_text("synthetic-onboarding-password")
    password.chmod(0o600)
    recipe_path = (Path(__file__).resolve().parents[1]
                   / "crates/daemon/src/wire/daemon_settings/acp-catalog.json")
    recipes = json.loads(recipe_path.read_text())
    for name in ("junie", "codewhale", "npx", "uvx"):
        program = commands / name
        program.write_text("#!/bin/sh\ntouch \"$ACP_TEST_MARKER\"\nexit 91\n")
        program.chmod(0o700)
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": f"{commands}:{os.defpath}",
           "LANG": "C.UTF-8", "TOKIO_WORKER_THREADS": "2", "ACP_TEST_MARKER": str(marker)}
    config = home / "config.json"
    config.write_text(json.dumps({"listen": "127.0.0.1:0", "passwordFile": str(password),
                                 "providers": {"codex": {"probe": False}}}))

    def cli(*args):
        return json.loads(subprocess.check_output([binary, "--home", home, *args],
                                                  env=env, text=True, timeout=45))

    def owner(endpoint):
        return Wire(endpoint["listen"], (home / "runtime/local-credential").read_text(), str(uuid4()))

    def edit(wire, patch, error=None):
        identity = str(uuid4())
        wire.send("set_daemon_config_request", requestId=identity, config=patch)
        reply = wire.receive("rpc_error" if error else "set_daemon_config_response", identity)
        if error:
            assert reply["code"] == error, reply
            return None
        return reply["config"]["providers"]

    def recipe(name):
        spec = recipes[name]
        return {"extends": "acp", "label": spec["title"], "description": spec["description"],
                "command": spec["command"], "env": {}}

    register = {"providers": {name: recipe(name) for name in ("junie", "codewhale")}}
    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        with PasswordWire(endpoint["listen"], password.read_text()) as other:
            edit(other, register, "forbidden")
        with owner(endpoint) as wire:
            assert wire.server_info["features"]["providerRemoval"] is True
            for invalid in (
                {"providers": {"junie": {**recipe("junie"), "env": {"PATH": str(commands)}}}},
                {"providers": {"junie": {**recipe("junie"), "command": ["npx", "junie"]}}},
                {"providers": {"unknown": recipe("junie")}},
                {"removeProviders": ["codex"]},
                {**register, "removeProviders": ["junie"]},
            ):
                before = config.read_bytes()
                edit(wire, invalid, "invalid_request")
                assert config.read_bytes() == before
            view = edit(wire, register)
            for name in ("junie", "codewhale"):
                assert view[name] == {"enabled": True, "extends": "acp"}, view
                assert json.loads(config.read_text())["providers"][name]["probe"] is False
        refreshed = cli("--json", "rpc", "provider.refresh", '{"providers":["junie","codewhale"]}')
        assert {row["provider"] for row in refreshed["providers"]} >= {"junie", "codewhale"}
        assert not marker.exists()
        cli("daemon", "reload", "--format", "json")
        with owner(endpoint) as wire:
            remaining = edit(wire, {"removeProviders": ["junie"]})
            assert "junie" not in remaining and "codewhale" in remaining
            assert "junie" not in json.loads(config.read_text())["providers"]
            assert edit(wire, {"providers": {"junie": recipe("junie")}})["junie"]["extends"] == "acp"
        endpoint = host.restart()
        with owner(endpoint) as wire:
            assert "junie" in edit(wire, {"providers": {"codewhale": {"enabled": False}}})
        assert not marker.exists()
    print("PASS: owner-only native ACP add/remove/re-add, reload, validation, and no provider invocation")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-onboard-acp-provider-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
