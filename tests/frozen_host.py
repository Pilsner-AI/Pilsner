#!/usr/bin/env python3
"""Exercise actual frozen Paseo source daemons with the Rust SDK on loopback."""

import argparse
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import subprocess
import tempfile
import time


PINS = {"0.20.1": "ccec0727196aa4790a681349656ac01bdd51100e", "0.21.3": "78ce8ef31e010c3aaa8045b946b644d2a57e6db1"}


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def wait_for_listen(process, port):
    deadline = time.monotonic() + 40
    while time.monotonic() < deadline and process.poll() is None:
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.2) as sock:
                sock.sendall(f"GET /ws HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n".encode())
                if sock.recv(4096).startswith(b"HTTP/1.1 101"):
                    return
        except OSError:
            pass
        time.sleep(0.1)
    raise RuntimeError("frozen daemon did not listen")


def exercise(source, version, probe, node, git):
    for required in ("packages/server/src/server/daemon-worker.ts", "node_modules/tsx"):
        if not (source / required).exists():
            raise RuntimeError(f"Incomplete staged source for {version}: {required}")
    actual_version = json.loads((source / "package.json").read_text())["version"]
    if actual_version != version:
        raise RuntimeError(f"Staged release mismatch: {actual_version} != {version}")
    with tempfile.TemporaryDirectory(prefix="frozen-paseo-") as temporary:
        root = Path(temporary).resolve()
        profile, paseo, repo, path = (root / name for name in ("profile", "paseo", "repo", "bin"))
        for directory in (profile, paseo, repo, path):
            directory.mkdir(mode=0o700)
        (path / "git").symlink_to(git)
        port = free_port()
        env = {
            "PATH": str(path), "HOME": str(profile), "XDG_CONFIG_HOME": str(profile / "config"),
            "XDG_DATA_HOME": str(profile / "data"), "XDG_STATE_HOME": str(profile / "state"),
            "XDG_CACHE_HOME": str(profile / "cache"), "TMPDIR": str(root), "PASEO_HOME": str(paseo),
            "PASEO_LISTEN": f"127.0.0.1:{port}", "PASEO_RELAY_ENABLED": "false",
            "PASEO_PASSWORD": "fixture-only-password", "FROZEN_FIXTURE_PASSWORD": "fixture-only-password",
            "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null", "TZ": "UTC",
        }
        for command in (("init", "-q", "-b", "frozen-fixture"), ("add", "."),
                        ("-c", "user.name=Fixture", "-c", "user.email=fixture.invalid@example.invalid", "commit", "-qm", "fixture")):
            if command[0] == "add":
                (repo / "fixture.txt").write_text("initial\n")
            subprocess.run([git, *command], cwd=repo, env=env, check=True, timeout=10)
        (repo / "fixture.txt").write_text("dirty\n")
        (paseo / "config.json").write_text(json.dumps({"pluginsEnabled": False, "agents": {"providers": {
            name: {"enabled": False} for name in ("codex", "claude", "copilot", "pi", "omp", "opencode", "gemini", "cursor", "kimi", "qwen")}}}))
        log_path = root / "daemon.log"
        with log_path.open("wb") as log:
            process = subprocess.Popen([node, "--import", "tsx", "packages/server/src/server/daemon-worker.ts", "--no-mcp", "--no-inject-mcp", "--no-web-ui"],
                                       cwd=source, env=env, stdout=log, stderr=log, start_new_session=True)
            try:
                wait_for_listen(process, port)
                subprocess.run([probe, f"ws://127.0.0.1:{port}/ws", version, str(repo)], env=env, check=True, timeout=45)
            except (RuntimeError, subprocess.SubprocessError):
                print(log_path.read_text(errors="replace")[-12000:], flush=True)
                raise
            finally:
                if process.poll() is None:
                    os.killpg(process.pid, signal.SIGTERM)
                    try:
                        process.wait(timeout=6)
                    except subprocess.TimeoutExpired:
                        os.killpg(process.pid, signal.SIGKILL)
                        process.wait(timeout=6)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stage", type=lambda value: Path(value).resolve())
    parser.add_argument("probe", type=lambda value: Path(value).resolve())
    parser.add_argument("--version", choices=PINS)
    args = parser.parse_args()
    if os.environ.get("PILSNER_OFFLINE") != "1":
        parser.error("run through meshify-run with PILSNER_OFFLINE=1")
    node, git = (shutil.which(name) for name in ("node", "git"))
    if not node or not git:
        parser.error("Node and Git are required")
    for version in ([args.version] if args.version else PINS):
        print(f"Checking Paseo {version} ({PINS[version]})", flush=True)
        exercise(args.stage / version, version, args.probe, node, git)


if __name__ == "__main__":
    main()
