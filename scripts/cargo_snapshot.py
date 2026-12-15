#!/usr/bin/env python3
"""Convert resolved registry dependencies to GitHub's snapshot format."""
import datetime
import json
import os
import subprocess
import sys
from pathlib import Path
from urllib.parse import quote


ROOTS = (".", "enterprise", "enterprise-host", "commercial/billing", "commercial/issuer")


def resolved(metadata):
    nodes = {n["id"]: n["deps"] for n in metadata["resolve"]["nodes"]}
    purls = {p["id"]: f'pkg:cargo/{quote(p["name"])}@{quote(p["version"])}'
             for p in metadata["packages"] if (p["source"] or "").startswith("registry+")}
    direct = {d["pkg"] for root in metadata["workspace_members"] for d in nodes[root]}
    graph = {purl: {"package_url": purl, "relationship": "direct" if i in direct else "indirect",
                    "dependencies": sorted({purls[d["pkg"]] for d in nodes[i] if d["pkg"] in purls})}
             for i, purl in sorted(purls.items())}
    if not graph:
        raise ValueError("no resolved registry packages")
    return graph


def snapshot(env):
    manifests = {}
    for directory in ROOTS:
        root = Path(directory)
        lock = (root / "Cargo.lock").as_posix()
        metadata = json.loads(subprocess.check_output([
            "cargo", "metadata", "--format-version", "1", "--all-features", "--locked",
            "--manifest-path", root / "Cargo.toml",
        ]))
        if Path(metadata["workspace_root"]).resolve() != root.resolve():
            raise ValueError(f"unexpected Cargo workspace for {lock}")
        manifests[lock] = {
            "name": lock, "file": {"source_location": lock}, "resolved": resolved(metadata),
        }
        print(f"{lock}: {len(manifests[lock]['resolved'])} resolved packages", file=sys.stderr)
    return {
        "version": 0, "sha": env["GITHUB_SHA"], "ref": env["GITHUB_REF"],
        "scanned": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "job": {"id": env["GITHUB_RUN_ID"], "correlator": "pilsner-cargo-all-targets"},
        "detector": {"name": "pilsner-cargo-metadata", "version": "2", "url": "https://github.com/Pilsner-AI/Pilsner-Private"},
        "manifests": manifests,
    }


if __name__ == "__main__":
    json.dump(snapshot(os.environ), sys.stdout)
