#!/usr/bin/env python3
"""Measure concurrent local PTY delivery on a disposable Pilsner host."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from mcp_fixture import FixtureHost
from service_journey import stop_owned_worker


def checksum(path):
    with path.open("rb") as stream:
        return sha256(stream.read()).hexdigest()


def run(release, samples, padding, stdio):
    binary = release / "pilsner"
    probe = release / "examples" / "terminal_load"
    with tempfile.TemporaryDirectory(prefix="terminal-load-") as scratch:
        root = Path(scratch).resolve()
        home = root / "host"
        home.mkdir(mode=0o700)
        (root / "repo").mkdir()
        (home / "config.json").write_text(json.dumps({
            "listen": "127.0.0.1:0",
            "providers": {name: {"disabled": True, "probe": False}
                          for name in ("codex", "claude", "opencode", "omp", "pi", "copilot")},
        }))
        env = {"HOME": str(home), "PATH": os.defpath, "TMPDIR": scratch,
               "LANG": "C", "SHELL": "/bin/sh", "ENV": os.devnull,
               "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
        args = [probe, root, str(samples), str(padding)]
        if stdio:
            endpoint = root / "fixture-ssh"
            endpoint.write_text(
                "#!/usr/bin/python3\n"
                "import os, sys\n"
                "assert sys.argv[-3:] == ['--', 'terminal-fixture', 'pilsner ssh-stdio']\n"
                "binary = os.environ['PILSNER_FIXTURE_BINARY']\n"
                "os.execv(binary, [binary, '--home', os.environ['HOME'], 'ssh-stdio'])\n"
            )
            endpoint.chmod(0o700)
            env["PILSNER_FIXTURE_BINARY"] = str(binary)
            args.append("--stdio-fixture")
        try:
            with FixtureHost(binary, home, env) as host:
                host.start()
                measured = subprocess.check_output(args, env=env, cwd=root, timeout=240)
        finally:
            stop_owned_worker(home / "runtime" / "worker.json")
        record = json.loads(measured)
        assert record["samples"] == samples and record["paddingBytes"] == padding
        assert len(record["latencyUs"]) == samples
        assert all(len(row) == record["terminals"] == 10 for row in record["latencyUs"])
        return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("release", type=Path, help="release directory containing the host, worker and example")
    parser.add_argument("output", type=Path)
    parser.add_argument("--samples", type=int, default=100)
    parser.add_argument("--stdio-fixture", action="store_true",
                        help="exercise SSH framing via local pipes, without an SSH server")
    args = parser.parse_args()
    if not sys.platform.startswith("linux") or not 1 <= args.samples <= 1000:
        parser.error("use Linux and 1 to 1000 samples")
    if args.output.exists() or args.output.is_symlink():
        parser.error("select a new output file")
    release = args.release.resolve(strict=True)
    report = {
        "schema": 1, "os": platform.platform(), "cpuCount": os.cpu_count(),
        "transport": "local-ssh-stdio" if args.stdio_fixture else "direct-websocket",
        "revision": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
        "binaries": {path: checksum(release / path) for path in
                     ("pilsner", "pilsner-terminal-worker", "examples/terminal_load")},
        "probeSource": checksum(ROOT / "crates/client/examples/terminal_load.rs"),
        "trials": [],
    }
    for padding in (1, 4096, 65536):
        record = run(release, args.samples, padding, args.stdio_fixture)
        report["trials"].append(record)
        print({key: value for key, value in record.items() if key != "latencyUs"}, flush=True)
    with args.output.open("x") as stream:
        json.dump(report, stream, indent=2)
        stream.write("\n")


if __name__ == "__main__":
    main()
