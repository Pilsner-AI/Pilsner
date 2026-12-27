#!/usr/bin/env python3
"""Exercise Linux packaging with unique, disposable Pilsner build paths."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import tomllib

from release_candidate import BUILD, REQUIRED, LEGAL, ROOT, qualified


def exercise(base: Path) -> None:
    release, output, evidence = (base / name for name in ("release", "out", "evidence"))
    release.mkdir()
    evidence.mkdir()
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    for name in REQUIRED:
        (release / name).write_text(f"#!/bin/sh\ntest \"$1\" = --version || exit 2\necho '{name} {version}'\n")

    def invoke(*options):
        return subprocess.run(
            [sys.executable, "-B", "scripts/release_candidate.py", "--release-dir", str(release),
             "--output-dir", str(output), "--evidence-dir", str(evidence), *options],
            cwd=ROOT, capture_output=True, text=True, timeout=60,
        )

    result = invoke()
    assert result.returncode == 0, result.stderr
    manifest = json.loads(result.stdout)
    assert manifest["publishable"] is False and manifest["release_mode"] == "candidate"
    package = Path(manifest["package"])
    digest = hashlib.sha256(package.read_bytes()).hexdigest()
    assert manifest["sha256"] == digest
    with tarfile.open(package) as archive:
        assert archive.getnames() == [*REQUIRED, *LEGAL]
        for member in archive:
            assert member.isfile() and member.uid == member.gid == 0
            assert member.mode == (0o755 if member.name in REQUIRED else 0o644)
            source = (release if member.name in REQUIRED else ROOT) / member.name
            assert archive.extractfile(member).read() == source.read_bytes()
    for name in REQUIRED:
        os.utime(release / name, (1, 1))
        (release / name).chmod(0o700)
    assert json.loads(invoke().stdout)["sha256"] == digest

    worker = release / "pilsner-terminal-worker"
    saved = worker.read_bytes()
    worker.write_text("#!/bin/sh\necho 'pilsner-terminal-worker 0.0.0'\n")
    rejected = invoke()
    assert rejected.returncode != 0 and "unexpected release executable or version" in rejected.stderr
    assert hashlib.sha256(package.read_bytes()).hexdigest() == digest
    worker.write_bytes(saved)

    blocked = invoke("--production")
    assert blocked.returncode != 0 and "production release blocked" in blocked.stderr
    assert "24-hour" not in blocked.stderr and "commercial-qualification" in blocked.stderr
    assert invoke("--operator-waiver", str(base / "unused")).returncode == 2
    assert invoke("--output-dir", "/tmp").returncode != 0

    # A stale, partial, corrupt or modified report cannot qualify a different build.
    record = evidence / "commercial-qualification-test.json"
    log = evidence / "trial.log"
    log.write_bytes(b"synthetic qualification test")
    check = {"status": "pass", "evidence": log.name,
             "sha256": hashlib.sha256(log.read_bytes()).hexdigest()}
    record.write_text("[]")
    assert not qualified(evidence, "commercial-qualification", manifest["commit"])
    sample = {"qualified": True, "status": "pass", "commit": manifest["commit"],
              "issuer": check, "billing": check}
    record.write_text(json.dumps(sample))
    assert not qualified(evidence, "commercial-qualification", manifest["commit"])
    sample["stripe_test_mode"] = check
    record.write_text(json.dumps(sample))
    assert not qualified(evidence, "commercial-qualification", "unrelated")
    assert qualified(evidence, "commercial-qualification", manifest["commit"])
    log.write_bytes(b"changed")
    assert not qualified(evidence, "commercial-qualification", manifest["commit"])
    print("PASS: reproducible archive, modes and checksums; partial and unrelated evidence refused")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="release-candidate-test-", dir=BUILD) as directory:
        exercise(Path(directory))
