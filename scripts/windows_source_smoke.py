#!/usr/bin/env python3
"""Run the synthetic Windows host recovery journey on source-built CLI binaries."""
import argparse
import json
import os
from pathlib import Path
import platform
import tempfile

from windows_native_smoke import REF, require, sha256, windows_fixture, recovery_smoke


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for handle in ("candidate", "baseline"):
        parser.add_argument(f"--{handle}", type=Path, required=True)
        parser.add_argument(f"--{handle}-revision", required=True)
    parser.add_argument("--scratch", type=Path, required=True)
    args = parser.parse_args()
    if os.name != "nt" or platform.machine().lower() not in {"amd64", "x86_64"}:
        parser.error("source-built smoke requires native Windows x64")

    def evidence(path, revision):
        require(path.name.lower() == "pilsner.exe" and path.is_file(), "expected source-built pilsner.exe")
        require(REF.fullmatch(revision), "expected a full source revision")
        return {"commit": revision, "binary_sha256": sha256(path)}

    current, previous = args.candidate.resolve(strict=True), args.baseline.resolve(strict=True)
    require(current.parent != previous.parent, "candidate and baseline must be separate builds")
    candidate, baseline = evidence(current, args.candidate_revision), evidence(previous, args.baseline_revision)
    report = {"mode": "native-windows-x64-source", "candidate": candidate, "baseline": baseline}
    with tempfile.TemporaryDirectory(prefix="pilsner-native-", dir=args.scratch) as temporary:
        root = Path(temporary)
        cli, host, _, snapshot, _, _ = windows_fixture(root)
        # The portable harness checks readiness, loopback HTTP and clean shutdown.
        recovery_smoke(root, current.parent, previous.parent, cli, host, snapshot, candidate, baseline, report)
    report["native_execution"] = "passed"
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
