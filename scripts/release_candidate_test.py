#!/usr/bin/env python3
"""Smoke-test the release candidate packager with isolated SSD fixtures."""
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PACKAGER = ROOT / "scripts/release_candidate.py"


def main() -> None:
    base = Path("/srv/meshify/.meshify-work/cache/release-candidate-test")
    if base.exists():
        shutil.rmtree(base)
    base.mkdir(parents=True)
    release = base / "release"
    output = base / "out"
    release.mkdir()
    for name in ("pilsner", "pilsner-terminal-worker"):
        (release / name).write_bytes((name + " fixture\n").encode())
    result = subprocess.run(
        ["python3", str(PACKAGER), "--release-dir", str(release), "--output-dir", str(output)],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    )
    manifest = json.loads(result.stdout)
    assert manifest["publishable"] is False
    assert Path(manifest["package"]).is_file()
    blocked = subprocess.run(
        ["python3", str(PACKAGER), "--production", "--release-dir", str(release),
         "--output-dir", str(output)],
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    assert blocked.returncode != 0
    assert "production release blocked" in blocked.stderr
    print("PASS: candidate packaging, checksum manifest, and production gate")


if __name__ == "__main__":
    main()
