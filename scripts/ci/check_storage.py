#!/usr/bin/env python3
"""Refuse local container jobs that could put build layers on Meshify's boot disk."""
import os
from pathlib import Path
import socket
import subprocess

VOLUME = Path("/srv/meshify")
ROOT = VOLUME / "pilsner"


def check():
    if socket.gethostname().split(".")[0] != "meshify" and not ROOT.is_dir():
        return
    if not VOLUME.is_mount() or VOLUME.stat().st_dev == Path("/").stat().st_dev:
        raise SystemExit("Meshify storage is not mounted separately; refusing to build")
    device = VOLUME.stat().st_dev
    for path in (Path.cwd(), ROOT, Path(os.environ.get("TMPDIR", "/tmp")),
                 Path(os.environ.get("DOCKER_CONFIG", "/nonexistent"))):
        if not path.exists() or path.stat().st_dev != device:
            raise SystemExit(f"Run scripts/meshify-run first: {path} is not on the build volume")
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
    check()
