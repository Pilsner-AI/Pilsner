#!/usr/bin/env python3
"""Qualify the native Tailscale CLI with a read-only synthetic status command."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost


def exercise(binary, root):
    home = root / "home"
    home.mkdir(mode=0o700)
    tools = root / "bin"
    tools.mkdir(mode=0o700)
    fixture = tools / "tailscale"
    fixture.write_text(
        '#!/bin/sh\n[ "$*" = "status --json --peers=false" ] || exit 9\n'
        'printf \'%s\\n\' \'{"BackendState":"Running","Self":{"TailscaleIPs":["100.71.42.8"]}}\'\n',
    )
    fixture.chmod(0o700)
    secret = home / "fixture-password"
    secret.write_text("synthetic-tailscale-cli-password")
    secret.chmod(0o600)
    (home / "config.json").write_text(json.dumps({"passwordFile": str(secret)}))
    env = {"HOME": str(root), "PATH": str(tools), "TMPDIR": str(root), "LANG": "C.UTF-8"}

    def command(*args):
        proc = subprocess.run(
            [binary, "--home", home, "--json", "daemon", "tailscale", *args],
            env=env, capture_output=True, text=True, timeout=15,
        )
        assert proc.returncode == 0, "Tailscale command failed: " + " ".join(args)
        return json.loads(proc.stdout)

    with FixtureHost(binary, home, env) as host:
        listen = host.start()["listen"]
        assert command("status")["state"] == "off"
        pending = command("enable")
        assert pending["state"] == "waiting"
        assert pending["address"] == "100.71.42.8:" + listen.rsplit(":", 1)[1]
        host.restart()
        assert command("status")["state"] == "waiting"
        assert command("disable")["state"] == "off"
        assert json.loads((home / "tailscale.json").read_text()) is False
    print("PASS: native Tailscale CLI reports a discovered address, persists intent, and disables it")


if __name__ == "__main__":
    assert len(sys.argv) == 2
    with tempfile.TemporaryDirectory(prefix="tailscale-cli-") as root:
        exercise(Path(sys.argv[1]), Path(root))
