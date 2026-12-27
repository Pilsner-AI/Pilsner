#!/usr/bin/env python3
"""Package a verified Linux candidate without writing outside Meshify storage."""
import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import tomllib

from parity import STATES, validate

ROOT = Path(__file__).resolve().parents[1]
# Keep release staging on the dedicated SSD volume. The legacy path remains a
# fallback for older checkouts, but is never preferred when Meshify SSD storage
# is available.
MESHIFY = Path("/srv/meshify-work")
# The launcher exposes the canonical mount inside its namespace. Prefer it so
# the package never falls back to an unmounted alias that is read-only there.
CANONICAL_MESHIFY = Path("/srv/meshify/.meshify-work")
if CANONICAL_MESHIFY.is_dir():
    MESHIFY = CANONICAL_MESHIFY
elif not MESHIFY.is_dir():
    MESHIFY = CANONICAL_MESHIFY
BUILD = MESHIFY / "build/pilsner"
REQUIRED = (
    "pilsner", "pilsner-terminal-worker", "pilsner-mcp", "pilsner-automation",
    "pilsner-hub", "pilsner-hub-connector", "pilsner-relay",
)
LEGAL = ("README.md", "LICENSE", "LICENSE-APACHE", "NOTICE")


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


QUALIFICATIONS = {
    "native-qualification": ("linux-x86_64", "linux-arm64", "windows-x64", "macos-arm64",
                             "macos-x64", "ios", "android"),
    "external-integration": ("hub", "identity_provider", "external_provider_webhooks"),
    "commercial-qualification": ("issuer", "billing", "stripe_test_mode"),
}


def parity_counts() -> dict[str, int]:
    rows = json.loads((ROOT / "docs/parity.json").read_text())
    validate(rows)
    return {state: sum(row["status"] == state for row in rows) for state in sorted(STATES)}


def qualified(directory: Path, category: str, commit: str) -> bool:
    for path in directory.glob(f"{category}*.json"):
        if path.is_symlink() or not path.is_file():
            continue
        try:
            record = json.loads(path.read_bytes())
        except (OSError, ValueError):
            continue
        if (not isinstance(record, dict) or record.get("commit") != commit
                or record.get("status") != "pass" or record.get("qualified") is not True):
            continue
        checks = record.get("platforms") if category == "native-qualification" else record
        if isinstance(checks, dict) and all(
            check_passed(directory, checks.get(key)) for key in QUALIFICATIONS[category]
        ):
            return True
    return False


def check_passed(directory: Path, check: object) -> bool:
    if not isinstance(check, dict) or check.get("status") != "pass":
        return False
    name = check.get("evidence")
    if not isinstance(name, str) or not name or Path(name).name != name:
        return False
    path = directory / name
    return (not path.is_symlink() and path.is_file() and path.stat().st_size > 0
            and check.get("sha256") == sha256(path))


def package_files(destination: Path, files: list[Path], epoch: int) -> None:
    with tempfile.TemporaryDirectory(dir=destination.parent) as staging:
        pending = Path(staging) / "archive"
        with pending.open("wb") as raw, gzip.GzipFile(
            filename="", fileobj=raw, mode="wb", mtime=0
        ) as zipped, tarfile.open(fileobj=zipped, mode="w", format=tarfile.USTAR_FORMAT) as archive:
            for path in files:
                info = tarfile.TarInfo(path.name)
                info.mtime = epoch
                info.size = path.stat().st_size
                info.mode = 0o755 if path.name in REQUIRED else 0o644
                with path.open("rb") as stream:
                    archive.addfile(info, stream)
        pending.replace(destination)


def verified_bundle(destination: Path, binaries: list[Path], epoch: int, version: str) -> None:
    # Probe private copies so a concurrent Cargo rebuild cannot swap in another worker.
    with tempfile.TemporaryDirectory(dir=destination.parent) as staging:
        directory = Path(staging)
        environment = {"PATH": os.defpath, "HOME": staging, "TMPDIR": staging,
                       "LANG": "C", "TOKIO_WORKER_THREADS": "1"}
        copies = []
        for source in binaries:
            copy = directory / source.name
            shutil.copyfile(source, copy)
            copy.chmod(0o500)
            copies.append(copy)
        for binary in copies:
            result = subprocess.run([binary, "--version"], cwd=directory, env=environment,
                                    stdin=subprocess.DEVNULL, capture_output=True, timeout=10)
            if (result.returncode or result.stderr or
                    result.stdout != f"{binary.name} {version}\n".encode("ascii")):
                raise SystemExit(f"unexpected release executable or version: {binary.name}")
        package_files(destination, [*copies, *(ROOT / name for name in LEGAL)], epoch)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--release-dir", type=Path, required=True,
                        help="release-profile directory containing the Community binaries")
    parser.add_argument("--output-dir", type=Path, default=BUILD / "release")
    parser.add_argument("--production", action="store_true",
                        help="require parity evidence before packaging")
    parser.add_argument("--evidence-dir", type=Path, default=BUILD / "evidence")
    args = parser.parse_args()

    release_dir = args.release_dir.resolve()
    output_dir = args.output_dir.resolve()
    evidence_dir = args.evidence_dir.resolve()
    for path in (release_dir, output_dir, evidence_dir):
        if not path.is_relative_to(BUILD) or (path.exists() and path.stat().st_dev != BUILD.stat().st_dev):
            raise SystemExit(f"refusing path outside Pilsner build storage: {path}")
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    commit, timestamp = subprocess.check_output(
        ["git", "show", "-s", "--format=%H %ct", "HEAD"], cwd=ROOT, text=True
    ).split()
    counts = parity_counts()
    blockers = [f"{count} parity rows remain {state}" for state, count in counts.items()
                if count and state not in {"verified", "excluded"}]
    for category in QUALIFICATIONS:
        if not qualified(evidence_dir, category, commit):
            blockers.append(f"{category} has no complete passing record for {commit}")
    if args.production and blockers:
        raise SystemExit("production release blocked: " + "; ".join(blockers))
    binaries = [release_dir / name for name in REQUIRED]
    missing = [str(path) for path in binaries if path.is_symlink() or not path.is_file()]
    if missing:
        raise SystemExit("missing release binaries: " + ", ".join(missing))
    for name in LEGAL:
        if not (ROOT / name).is_file():
            raise SystemExit(f"missing legal file: {name}")

    short = commit[:8]
    output_dir.mkdir(parents=True, exist_ok=True)
    package = output_dir / f"pilsner-linux-x86_64-{version}-{short}.tar.gz"
    verified_bundle(package, binaries, int(timestamp), version)
    manifest = {
        "product": "Pilsner",
        "version": version,
        "commit": commit,
        "publishable": args.production and not blockers,
        "release_mode": "qualified" if args.production else "candidate",
        "parity": counts,
        "blockers": blockers,
        "package": str(package),
        "sha256": sha256(package),
        "files": [*REQUIRED, *LEGAL],
    }
    manifest_path = output_dir / f"pilsner-{version}-candidate-manifest-{short}.json"
    with tempfile.TemporaryDirectory(dir=output_dir) as staging:
        pending = Path(staging) / "manifest"
        pending.write_text(json.dumps(manifest, indent=2) + "\n")
        pending.replace(manifest_path)
    print(json.dumps(manifest, indent=2))


if __name__ == "__main__":
    main()
