#!/usr/bin/env python3
"""Package a verified Linux candidate without writing outside Meshify storage."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tarfile

ROOT = Path(__file__).resolve().parents[1]
MESHIFY = Path("/srv/meshify/.meshify-work")
BUILD = MESHIFY / "build/pilsner"
REQUIRED = ("pilsner", "pilsner-terminal-worker")
LEGAL = ("README.md", "LICENSE", "LICENSE-APACHE", "NOTICE")


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def parity_counts() -> dict[str, int]:
    rows = json.loads((ROOT / "docs/parity.json").read_text())
    return {state: sum(row["status"] == state for row in rows)
            for state in ("verified", "inventoried", "excluded")}


def passed_evidence(evidence_dir: Path, pattern: str) -> bool:
    """Require a structured qualification record to explicitly pass."""
    for path in evidence_dir.glob(pattern):
        try:
            record = json.loads(path.read_text())
        except (OSError, json.JSONDecodeError):
            continue
        if record.get("status") == "pass" or record.get("qualified") is True:
            return True
    return False


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--release-dir", type=Path, required=True,
                        help="release-profile directory containing the two binaries")
    parser.add_argument("--output-dir", type=Path, default=BUILD / "release")
    parser.add_argument("--production", action="store_true",
                        help="require parity evidence before packaging")
    parser.add_argument("--evidence-dir", type=Path, default=BUILD / "evidence")
    parser.add_argument("--operator-waiver", type=Path,
                        help="explicit operator waiver for unresolved release evidence")
    args = parser.parse_args()

    release_dir = args.release_dir.resolve()
    output_dir = args.output_dir.resolve()
    for path in (release_dir, output_dir):
        if not path.is_relative_to(MESHIFY):
            raise SystemExit(f"refusing path outside Meshify storage: {path}")
    counts = parity_counts()
    evidence_dir = args.evidence_dir.resolve()
    if not evidence_dir.is_relative_to(MESHIFY):
        raise SystemExit(f"refusing evidence path outside Meshify storage: {evidence_dir}")
    blockers = []
    if counts["inventoried"]:
        blockers.append(f"{counts['inventoried']} parity rows remain inventoried")
    if not any(evidence_dir.glob("host-24h*.jsonl")) and not passed_evidence(evidence_dir, "host-24h*.json"):
        blockers.append("24-hour stability evidence is missing")
    if not passed_evidence(evidence_dir, "native-qualification*.json"):
        blockers.append("native Windows/macOS/iOS/Android qualification is missing")
    if not passed_evidence(evidence_dir, "external-integration*.json"):
        blockers.append("external Hub/identity-provider integration evidence is missing")
    if not passed_evidence(evidence_dir, "commercial-qualification*.json"):
        blockers.append("commercial/Stripe qualification evidence is missing")
    waiver = None
    if args.operator_waiver:
        waiver_path = args.operator_waiver.resolve()
        if not waiver_path.is_relative_to(MESHIFY) or not waiver_path.is_file():
            raise SystemExit(f"invalid operator waiver path: {waiver_path}")
        try:
            waiver = json.loads(waiver_path.read_text())
        except (OSError, json.JSONDecodeError) as error:
            raise SystemExit(f"invalid operator waiver: {error}")
        if waiver.get("authorized") is not True or not waiver.get("operator"):
            raise SystemExit("operator waiver must set authorized=true and operator")
    if args.production and blockers and waiver is None:
        raise SystemExit("production release blocked: " + "; ".join(blockers))
    binaries = [release_dir / name for name in REQUIRED]
    missing = [str(path) for path in binaries if not path.is_file()]
    if missing:
        raise SystemExit("missing release binaries: " + ", ".join(missing))
    for name in LEGAL:
        if not (ROOT / name).is_file():
            raise SystemExit(f"missing legal file: {name}")

    commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    short = commit[:8]
    output_dir.mkdir(parents=True, exist_ok=True)
    package = output_dir / f"pilsner-linux-x86_64-0.1.0-{short}.tar.gz"
    with tarfile.open(package, "w:gz") as archive:
        for path in binaries:
            archive.add(path, arcname=path.name, recursive=False)
        for name in LEGAL:
            archive.add(ROOT / name, arcname=name, recursive=False)
    manifest = {
        "product": "Pilsner",
        "version": "0.1.0",
        "commit": commit,
        "publishable": not blockers or waiver is not None,
        "release_mode": "operator-waived" if blockers and waiver else "qualified",
        "parity": counts,
        "blockers": blockers,
        "waiver": waiver,
        "package": str(package),
        "sha256": sha256(package),
        "files": [*REQUIRED, *LEGAL],
    }
    manifest_path = output_dir / f"pilsner-0.1.0-candidate-manifest-{short}.json"
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n")
    print(json.dumps(manifest, indent=2))


if __name__ == "__main__":
    main()
