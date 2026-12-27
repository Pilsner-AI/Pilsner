#!/usr/bin/env python3
"""Measure isolated terminal echo through Chromium, packaged Electron, or a raw WebSocket."""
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
from terminal_raw import measure as measure_raw

# Shell echo cannot satisfy the probe: the response includes an increasing sequence.
PULSE = r"""
import os, tty
tty.setraw(0)
pixel = os.path.exists("pixel-trial")
typing = os.path.exists("typing-trial")
if typing:
    os.write(1, b"\x1b[?25l\x1b[2;1H")
elif pixel:
    # Start at the bottom. Scrolling keeps the latest completed echo on the same row.
    os.write(1, b"\x1b[999;1H")
def emit(index, text):
    if typing and index >= 0:
        # The untimed reset selected this background. The echo itself is plain ASCII.
        os.write(1, b"          " + text)
        return
    if pixel:
        color = b"51;153;255" if index < 0 else (b"225;82;66" if index % 2 else b"14;172;105")
        text = b"\x1b[48;2;" + color + b"m          \x1b[0m" + text
    os.write(1, text + b"\r\n")
emit(-1, b"PULSE_READY")
for i in range(1100):
    if typing:
        assert os.read(0, 1) == b"."
        color = b"225;82;66" if i % 2 else b"14;172;105"
        os.write(1, b"\x1b[2;1H\x1b[48;2;51;153;255m          \x1b[0m\x1b[K\x1b[2;1H\x1b[48;2;" + color + b"m")
    key = os.read(0, 1)
    if key == b"0":
        break
    assert b"a" <= key <= b"z"
    emit(i, b"K%05d:%s;" % (i, key))
os.write(1, b"PULSE_DONE\r\n")
"""


def wait_for(condition, description, budget=60):
    deadline = time.monotonic() + budget
    while not condition():
        if time.monotonic() >= deadline:
            raise TimeoutError(description)
        time.sleep(0.05)


def checksum(path):
    digest = sha256()
    with path.open("rb") as file:
        for block in iter(lambda: file.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def revision():
    # Community exports are intentionally independent of private Git history.
    if (HERE.parent / "SOURCE.sha256").is_file():
        return "export:" + checksum(HERE.parent / "SOURCE.sha256")
    return subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=HERE, text=True).strip()


def desktop_artifacts(desktop, binary, dist):
    resources = desktop.parent / "resources"
    package_binary = resources / "bin/pilsner"
    package_dist = resources / "app-dist"
    if not desktop.is_file() or not os.access(desktop, os.X_OK):
        raise ValueError("--desktop must name an executable from the unpacked package")
    if not package_binary.is_file() or not binary.samefile(package_binary):
        raise ValueError("binary must be the unpacked desktop package's resources/bin/pilsner")
    if not package_dist.is_dir() or not dist.samefile(package_dist):
        raise ValueError("dist must be the unpacked desktop package's resources/app-dist")
    artifacts = {
        "executable": desktop,
        "app.asar": resources / "app.asar",
        "pilsner-client-engine.node": resources / "pilsner-client-engine.node",
        "pilsner-engine.wasm": package_dist / "pilsner-engine.wasm",
    }
    for name, path in artifacts.items():
        if not path.is_file():
            raise ValueError(f"unpacked desktop package is missing {name}")
    return {name: checksum(path) for name, path in artifacts.items()}


def trial(binary, dist, samples, streams, desktop=None, *, raw=False, pixel=None, typing=False):
    # The daemon and terminal worker require private homes even when the
    # benchmark is launched from a shell with a permissive umask.
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="term-ui-") as scratch:
        root = Path(scratch).resolve()
        home = root / "home"
        home.mkdir(mode=0o700)
        repo = root / "Timing"
        repo.mkdir()
        (repo / "pulse.py").write_text(PULSE)
        if pixel:
            (repo / "pixel-trial").touch()
        if typing:
            (repo / "typing-trial").touch()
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

        node_env = os.environ.copy()
        node_env.pop("PILSNER_TERMINAL_PIXEL", None)
        prefix = []
        if pixel:
            prefix = ["xvfb-run", "--auto-servernum", "--server-args=-screen 0 1440x900x24 -nolisten tcp"]
            node_env["PILSNER_TERMINAL_PIXEL"] = str(pixel)
        for key in ("PILSNER_TEST_DESKTOP", "PILSNER_DESKTOP_CLI", "PILSNER_DESKTOP_RENDERER"):
            node_env.pop(key, None)
        if desktop is not None:
            node_env["PILSNER_TEST_DESKTOP"] = str(desktop)
        else:
            node_env.pop("PILSNER_TEST_DESKTOP_NO_SANDBOX", None)

        try:
            run_args = () if raw else ("--web", str(dist))
            with FixtureHost(binary, home, env, run_args=run_args) as host:
                endpoint = host.start()
                workspace = cli("workspace", "create", repo, "--name", "Timing session")["id"]
                slots = [f"{i:02}" for i in range(streams)]

                def launch(slot):
                    return cli("run", "--no-wait", "--workspace", workspace, "--provider", "codex",
                               "--", f"STREAM_SLOT_{slot}")["id"]

                with ThreadPoolExecutor(max_workers=3) as pool:
                    agents = dict(zip(slots, pool.map(launch, slots)))
                wait_for(lambda: all((root / f"ready-{i}").exists() for i in slots), "stream start")

                def verify_host():
                    current = json.loads(host.endpoint.read_bytes())
                    identity = ("pid", "serverId", "listen")
                    assert all(current[key] == endpoint[key] for key in identity), (
                        "Benchmark host identity changed"
                    )
                    assert host.child.poll() is None and cli("daemon", "status")["pid"] == endpoint["pid"], (
                        "Benchmark host is no longer the authenticated fixture process"
                    )

                if raw:
                    verify_host()
                    record = measure_raw(root, endpoint, samples, streams)
                    verify_host()
                else:
                    if desktop is not None:
                        verify_host()
                    record = json.loads(subprocess.check_output(
                        [*prefix, "node", HERE / "terminal_browser.mjs", root, str(samples), str(streams)],
                        cwd=root, timeout=130, env=node_env,
                    ))
                    if desktop is not None:
                        verify_host()
                        assert record["client"] == "electron" and record["electron"], (
                            "Packaged trial did not identify an Electron renderer"
                        )
                    else:
                        # Retain support for the original Chromium harness output.
                        assert record.setdefault("client", "chromium") == "chromium"
                        assert record.setdefault("electron", None) is None
                    assert record["browser"] and record["renderer"] == "xterm-dom"
                    assert all(record["viewport"][key] > 0 for key in ("width", "height"))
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
    parser.add_argument("dist", type=Path, nargs="?", help="web distribution (required for browser trials)")
    parser.add_argument("output", type=Path)
    parser.add_argument("--samples", type=int, default=100)
    parser.add_argument("--streams", type=int, nargs="+", default=[0, 20])
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--raw", action="store_true", help="measure text input to binary echo without a browser")
    mode.add_argument("--desktop", type=Path, metavar="EXECUTABLE",
                        help="Qualify packaged Electron using this unpacked pilsner-desktop executable")
    parser.add_argument("--xvfb-pixel", type=Path, metavar="HELPER",
                        help="Observe a terminal marker on a private Linux Xvfb display")
    parser.add_argument("--typing", action="store_true",
                        help="Measure isolated printable replies within the viewport (requires --xvfb-pixel)")
    parser.add_argument("--build-revision", help="source revision of the host, worker and optional web build")
    args = parser.parse_args()
    if not sys.platform.startswith("linux") or not 1 <= args.samples <= 1000:
        parser.error("use Linux with 1 to 1000 samples")
    if not all(0 <= count <= 20 for count in args.streams):
        parser.error("choose 0 to 20 background agents")
    if args.output.exists() or args.output.is_symlink():
        parser.error("use a new output path")
    binary = args.binary.resolve(strict=True)
    pixel = args.xvfb_pixel.resolve(strict=True) if args.xvfb_pixel else None
    if args.typing and not pixel:
        parser.error("--typing requires --xvfb-pixel")
    if pixel and args.raw:
        parser.error("--xvfb-pixel requires a browser or packaged desktop trial")
    if pixel and (not pixel.is_file() or not os.access(pixel, os.X_OK)):
        parser.error("--xvfb-pixel needs an executable helper")
    if not args.raw and args.dist is None:
        parser.error("browser trials require the web distribution")
    dist = args.dist.resolve(strict=True) if not args.raw else None
    desktop = None
    desktop_hashes = None
    if args.desktop is not None:
        try:
            desktop = args.desktop.resolve(strict=True)
            desktop_hashes = desktop_artifacts(desktop, binary, dist)
        except (OSError, ValueError) as error:
            parser.error(str(error))
    report = {
        "schema": 2, "platform": platform.platform(), "cpuCount": os.cpu_count(),
        "revision": revision(), "buildRevision": args.build_revision,
        "cpu": next((line.split(":", 1)[1].strip()
                     for line in Path("/proc/cpuinfo").read_text().splitlines()
                     if line.startswith("model name")), platform.machine()),
        "memoryKiB": int(Path("/proc/meminfo").read_text().splitlines()[0].split()[1]),
        "sha256": {p.name: checksum(p) for p in (
            binary, binary.with_name("pilsner-terminal-worker"), HERE / "terminal_stream_provider.py",
            Path(__file__),
        )}, "trials": [],
    }
    if args.raw:
        report["sha256"]["terminal_raw.py"] = checksum(HERE / "terminal_raw.py")
    else:
        report["web"] = {p.relative_to(dist).as_posix(): checksum(p)
                         for p in sorted(dist.rglob("*")) if p.is_file()}
        report["sha256"]["index.html"] = checksum(dist / "index.html")
        report["sha256"]["terminal_browser.mjs"] = checksum(HERE / "terminal_browser.mjs")
    if desktop_hashes is not None:
        report["desktop"] = {"sha256": desktop_hashes}
    stages = ("roundTripMs",) if args.raw else ("toSendMs", "roundTripMs", "renderMs", "domMs", "nextFrameMs")
    if pixel:
        report["xvfbPixel"] = {"helperSha256": checksum(pixel), "display": "1440x900x24",
                               "workload": "typing" if args.typing else "scroll"}
        stages += ("pixelMs",)
    for count in args.streams:
        record = trial(binary, dist, args.samples, count, desktop, raw=args.raw, pixel=pixel, typing=args.typing)
        for key in stages:
            ordered = sorted(row[key] for row in record["samples"])
            record[key] = {f"p{q}": ordered[ceil(q * len(ordered) / 100) - 1] for q in (50, 95, 99)}
        report["trials"].append(record)
        print({key: value for key, value in record.items() if key != "samples"}, flush=True)
    with args.output.open("x") as out:
        json.dump(report, out, indent=2)
        out.write("\n")


if __name__ == "__main__":
    main()
