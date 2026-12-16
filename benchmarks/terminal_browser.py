#!/usr/bin/env python3
"""Measure input to xterm DOM output while synthetic agents stream on an isolated host."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
from math import ceil
import os
from pathlib import Path
import platform
import secrets
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tests"))
from mcp_fixture import FixtureHost
from service_journey import stop_owned_worker

# Shell echo cannot satisfy the probe: the response includes an increasing sequence.
PULSE = r"""
import os, tty
tty.setraw(0)
os.write(1, b"PULSE_READY\r\n")
for i in range(1100):
    key = os.read(0, 1)
    if key == b"0":
        break
    assert b"a" <= key <= b"z"
    os.write(1, b"K%05d:%s;\r\n" % (i, key))
os.write(1, b"PULSE_DONE\r\n")
"""


def wait_for(condition, description, budget=60):
    deadline = time.monotonic() + budget
    while not condition():
        if time.monotonic() >= deadline:
            raise TimeoutError(description)
        time.sleep(0.05)


def checksum(path):
    with path.open("rb") as file:
        return sha256(file.read()).hexdigest()


def revision():
    # Community exports are intentionally independent of private Git history.
    if (HERE.parent / "SOURCE.sha256").is_file():
        return "export:" + checksum(HERE.parent / "SOURCE.sha256")
    return subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=HERE, text=True).strip()


def trial(binary, dist, samples, streams):
    with tempfile.TemporaryDirectory(prefix="term-ui-") as scratch:
        root = Path(scratch).resolve()
        home = root / "home"
        home.mkdir(mode=0o700)
        repo = root / "Timing"
        repo.mkdir()
        (repo / "pulse.py").write_text(PULSE)
        (home / "pw").write_text(secrets.token_hex(32))
        (home / "pw").chmod(0o600)
        providers = {name: {"disabled": True, "probe": False} for name in
                     ("codex", "claude", "opencode", "omp", "pi", "copilot")}
        if streams:
            providers["codex"] = {
                "command": sys.executable, "probe": False,
                "args": ["-B", str(HERE / "terminal_stream_provider.py"), str(root)],
                "models": [{"id": "fixture-model", "label": "Fixture", "isDefault": True}],
                "defaultModel": "fixture-model",
            }
        (home / "config.json").write_text(json.dumps({
            "listen": "127.0.0.1:0", "passwordFile": str(home / "pw"), "providers": providers,
        }))
        env = {"HOME": str(home), "PATH": os.defpath, "TMPDIR": scratch, "LANG": "C.UTF-8",
               "SHELL": "/bin/sh", "ENV": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
               "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "4"}

        def cli(*args):
            return json.loads(subprocess.check_output(
                [binary, "--home", home, "--json", *args], env=env, cwd=repo, timeout=45,
            ))

        try:
            with FixtureHost(binary, home, env, run_args=("--web", str(dist))) as host:
                host.start()
                workspace = cli("workspace", "create", repo, "--name", "Timing session")["id"]
                slots = [f"{i:02}" for i in range(streams)]

                def launch(slot):
                    return cli("run", "--no-wait", "--workspace", workspace, "--provider", "codex",
                               "--", f"STREAM_SLOT_{slot}")["id"]

                with ThreadPoolExecutor(max_workers=3) as pool:
                    agents = dict(zip(slots, pool.map(launch, slots)))
                wait_for(lambda: all((root / f"ready-{i}").exists() for i in slots), "stream start")
                record = json.loads(subprocess.check_output(
                    ["node", HERE / "terminal_browser.mjs", root, str(samples), str(streams)],
                    cwd=root, timeout=130,
                ))
                assert len(record["samples"]) == samples and record["streams"] == streams
                start, finish = [int((root / tag).read_text()) for tag in ("measuring", "measured")]
                record["durationMs"] = (finish - start) / 1e6
                record["agentDeltas"] = []
                for slot, agent in agents.items():
                    done = root / f"done-{slot}"
                    wait_for(done.exists, f"stream completion for slot {slot}", budget=20)
                    stats = json.loads(done.read_text())
                    assert stats["firstNs"] <= start < finish <= stats["lastNs"], "stream did not span trial"
                    record["agentDeltas"].append(stats["count"])
                    rows = []
                    deadline = time.monotonic() + 30
                    after = 0
                    while not any(row["kind"] == "completed" for row in rows):
                        assert time.monotonic() < deadline, "missing completion"
                        page = cli("logs", agent, "--after", str(after))
                        if not page:
                            time.sleep(0.05)
                            continue
                        after = page[-1]["seq"]
                        rows.extend(page)
                    actual = "".join(r["data"]["text"] for r in rows if r["kind"] == "text_delta")
                    expected = "".join(f"S{slot}:{i:05d};" for i in range(stats["count"]))
                    assert actual == expected, f"missing or duplicated agent output for slot {slot}"
                return record
        finally:
            stop_owned_worker(home / "runtime/worker.json")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("dist", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--samples", type=int, default=100)
    parser.add_argument("--streams", type=int, nargs="+", default=[0, 20])
    parser.add_argument("--build-revision", help="Source revision of the host, worker and web build")
    args = parser.parse_args()
    if not sys.platform.startswith("linux") or not 1 <= args.samples <= 1000:
        parser.error("use Linux with 1 to 1000 samples")
    if not all(0 <= count <= 20 for count in args.streams):
        parser.error("choose 0 to 20 background agents")
    if args.output.exists() or args.output.is_symlink():
        parser.error("use a new output path")
    binary = args.binary.resolve(strict=True)
    dist = args.dist.resolve(strict=True)
    report = {
        "schema": 2, "platform": platform.platform(), "cpuCount": os.cpu_count(),
        "revision": revision(), "buildRevision": args.build_revision,
        "web": {p.relative_to(dist).as_posix(): checksum(p)
                for p in sorted(dist.rglob("*")) if p.is_file()},
        "cpu": next((line.split(":", 1)[1].strip()
                     for line in Path("/proc/cpuinfo").read_text().splitlines()
                     if line.startswith("model name")), platform.machine()),
        "memoryKiB": int(Path("/proc/meminfo").read_text().splitlines()[0].split()[1]),
        "sha256": {p.name: checksum(p) for p in (
            binary, binary.with_name("pilsner-terminal-worker"), dist / "index.html",
            HERE / "terminal_stream_provider.py", HERE / "terminal_browser.mjs", Path(__file__),
        )}, "trials": [],
    }
    for count in args.streams:
        record = trial(binary, dist, args.samples, count)
        for key in ("toSendMs", "roundTripMs", "renderMs", "domMs", "nextFrameMs"):
            ordered = sorted(row[key] for row in record["samples"])
            record[key] = {f"p{q}": ordered[ceil(q * len(ordered) / 100) - 1] for q in (50, 95, 99)}
        report["trials"].append(record)
        print({key: value for key, value in record.items() if key != "samples"}, flush=True)
    with args.output.open("x") as out:
        json.dump(report, out, indent=2)
        out.write("\n")


if __name__ == "__main__":
    main()
