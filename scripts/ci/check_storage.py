#!/usr/bin/env python3
"""Verify workstation isolation before builds, tests or container jobs."""
import argparse
import os
from pathlib import Path
import socket
import subprocess

VOLUME = Path("/srv/meshify")
WORK = VOLUME / ".meshify-work"
PROJECT = WORK / "projects/pilsner"
BUILD = WORK / "build/pilsner"
ROOT = WORK / "cache/pilsner"


def check_development():
    if not VOLUME.is_mount() or VOLUME.stat().st_dev == Path("/").stat().st_dev:
        raise SystemExit("Meshify storage is not mounted separately; refusing to build")
    if not os.statvfs("/").f_flag & os.ST_RDONLY or Path("/var/run/docker.sock").exists():
        raise SystemExit("The boot filesystem must be read-only and system Docker must be masked")
    device = VOLUME.stat().st_dev
    slot = os.environ.get("PILSNER_BUILD_SLOT", "")
    if not 1 <= len(slot) <= 24 or not all(c.isascii() and (c.isalnum() or c in "_-") for c in slot):
        raise SystemExit("Run scripts/meshify-run with a dedicated build slot")
    if slot in {"home", "worktrees"}:
        raise SystemExit("Reserved build slot")
    state = ROOT / "state" / slot
    scratch = ROOT / "scratch" / slot
    cargo = BUILD / "cargo"
    target = cargo / slot
    trees = BUILD / "worktrees"
    if Path.cwd().is_relative_to(trees) and Path.cwd() != trees:
        tree = Path.cwd().relative_to(trees).parts[0]
        target = cargo / "worktrees" / tree / slot
    if target.resolve() != target:
        raise SystemExit("Cargo targets must not alias another checkout")
    expected = {
        "CARGO_HOME": cargo / "home", "CARGO_TARGET_DIR": target,
        "PILSNER_HOME": state / "pilsner", "XDG_CONFIG_HOME": state / "config",
        "XDG_CACHE_HOME": state / "cache", "XDG_RUNTIME_DIR": state / "run",
        "XDG_DATA_HOME": state / "data", "XDG_STATE_HOME": state / "local",
        "NPM_CONFIG_CACHE": state / "npm", "npm_config_cache": state / "npm",
        "DOCKER_CONFIG": state / "docker", "PILSNER_CONTAINER_TMP": ROOT / "docker/fixtures" / slot,
        "PYTHONPYCACHEPREFIX": state / "python", "TMPDIR": scratch, "TEMP": scratch, "TMP": scratch,
    }
    pairs = [(Path.cwd(), Path.cwd()), (Path.home(), state / "profile"),
             (Path("/tmp"), scratch), (Path("/var/tmp"), scratch)]
    pairs.extend((Path(os.environ.get(key, "/")), target) for key, target in expected.items())
    for path, target in pairs:
        if (not path.is_dir() or not target.is_dir() or not path.samefile(target)
                or not any(target.resolve().is_relative_to(base) for base in (PROJECT, BUILD, ROOT))
                or path.stat().st_dev != device
                or os.statvfs(path).f_flag & os.ST_RDONLY):
            raise SystemExit(f"Run scripts/meshify-run first: {path} must use {target} on Meshify")
    if os.environ.get("DOCKER_CONTEXT") or os.environ.get("DOCKER_HOST") != f"unix://{ROOT}/docker/run/docker.sock":
        raise SystemExit("The isolated Pilsner Docker endpoint is required")
    for private in (WORK / "private/pilsner", Path("/srv/meshify-work/private/pilsner")):
        if not private.is_dir() or any(private.iterdir()):
            raise SystemExit("Private deployment identities must be hidden from development commands")
    return len(pairs)


def check():
    if socket.gethostname().split(".")[0] != "meshify" and not ROOT.is_dir():
        return
    check_development()
    device = VOLUME.stat().st_dev
    endpoint = ROOT / "docker/run/docker.sock"
    if (os.environ.get("DOCKER_CONTEXT") or os.environ.get("DOCKER_HOST") != f"unix://{endpoint}"
            or not endpoint.is_socket() or endpoint.stat().st_dev != device):
        raise SystemExit("The isolated Pilsner Docker socket is required; no fallback to system Docker")
    data = subprocess.check_output(
        ["docker", "info", "--format", "{{.DockerRootDir}}"], text=True, timeout=15
    ).strip()
    if Path(data).resolve() != ROOT / "docker/data" or Path(data).stat().st_dev != device:
        raise SystemExit("The selected engine is not using Pilsner's Meshify data root")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--development", action="store_true",
                        help="verify a Meshify build slot without requiring a running Docker engine")
    if parser.parse_args().development:
        print(f"Verified {check_development()} paths on {VOLUME}; boot volume read-only, system Docker masked")
    else:
        check()
