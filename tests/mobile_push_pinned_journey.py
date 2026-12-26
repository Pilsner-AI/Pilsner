#!/usr/bin/env python3
"""Qualify both frozen push clients without configuring notification delivery."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost

if __name__ == "__main__":
    assert len(sys.argv) == 6, "Usage: mobile_push_pinned_journey.py PILSNER NODE DEPS OLD NEW"
    binary, node, deps, older, current = sys.argv[1:]
    with tempfile.TemporaryDirectory(prefix="pinned-mobile-push-") as scratch:
        root = Path(scratch)
        home = root / "host"
        home.mkdir(mode=0o700)
        (home / "config.json").write_text(json.dumps({
            "listen": "127.0.0.1:0",
            "mobilePushDelivery": False,
            "providers": {name: {"disabled": True, "probe": False}
                          for name in ("codex", "claude", "copilot", "opencode", "pi", "omp")},
        }))
        env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8"}
        with FixtureHost(binary, home, env) as daemon:
            endpoint = daemon.start()
            credential = (home / "runtime/local-credential").read_text().strip()
            subprocess.run([
                node, Path(__file__).with_name("mobile_push_pinned_codec.mjs"),
                deps, older, current, endpoint["listen"], home / "data/pilsner.db",
            ], env={**env, "FIXTURE_LOCAL_CREDENTIAL": credential}, check=True, timeout=100)
