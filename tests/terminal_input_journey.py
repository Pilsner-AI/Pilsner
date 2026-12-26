#!/usr/bin/env python3
"""Exercise both frozen terminal clients against a disposable Rust host and a real PTY."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import tty

from mcp_fixture import FixtureHost
from service_journey import stop_owned_worker


def peer():
    tty.setraw(sys.stdin.fileno())
    pending = bytearray()
    modes = {
        2: (b"\x1b[?1003h\x1b[?1006h", b"SGR"),
        4: (b"\x1b[?1003l\x1b[?1006l\x1b[?9h", b"X10"),
        5: (b"\x1b[?9l\x1b[?1002h\x1b[?1005h", b"UTF8"),
    }
    print("READY", end="\r\n", flush=True)
    while data := os.read(sys.stdin.fileno(), 4096):
        for byte in data:
            if byte == 1:
                size = os.get_terminal_size(sys.stdin.fileno())
                print(f"READ:{size.lines}:{size.columns}:{pending.hex()}", end="\r\n", flush=True)
                pending.clear()
            elif byte == 6:
                sys.stdout.buffer.write(b"\x1b]11;?\x07\x1b[?996n")
                sys.stdout.buffer.flush()
                while (fragment := os.read(sys.stdin.fileno(), 1)):
                    pending.extend(fragment)
                    if fragment == b"n":
                        break
                print("QUERY", end="\r\n", flush=True)
            elif byte in modes:
                enable, name = modes[byte]
                sys.stdout.buffer.write(enable + name + b"\r\n")
                sys.stdout.buffer.flush()
            else:
                pending.append(byte)


def main(binary, node, deps, upstream_old, upstream_new):
    with tempfile.TemporaryDirectory(prefix="terminal-wire-") as directory:
        root = Path(directory).resolve()
        home, cwd = root / "home", root / "repo"
        home.mkdir(mode=0o700)
        cwd.mkdir()
        (home / "config.json").write_text(json.dumps({
            "listen": "127.0.0.1:0",
            "providers": {name: {"disabled": True, "probe": False}
                          for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
        }))
        env = {
            "HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath,
            "LANG": "C.UTF-8", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
        }
        try:
            with FixtureHost(binary, home, env) as daemon:
                listen = daemon.start()["listen"]
                token = (home / "runtime/local-credential").read_text().strip()
                workspace = subprocess.run(
                    [binary, "--home", home, "--json", "workspace", "create", cwd],
                    env=env, capture_output=True, text=True, timeout=20, check=True,
                )
                ident = json.loads(workspace.stdout)["id"]
                subprocess.run([
                    node, Path(__file__).with_name("terminal_input_codec.mjs"),
                    deps, upstream_old, upstream_new, listen, cwd, ident, sys.executable, str(Path(__file__).resolve()),
                ], env={**env, "TERMINAL_FIXTURE_CREDENTIAL": token}, check=True, timeout=180)
        finally:
            stop_owned_worker(home / "runtime/worker.json")


if __name__ == "__main__":
    if sys.argv[1:] == ["--pty"]:
        peer()
    else:
        assert len(sys.argv) == 6, "Usage: terminal_input_journey.py PILSNER NODE DEPS OLD NEW"
        main(*sys.argv[1:])
