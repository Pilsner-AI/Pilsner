#!/usr/bin/env python3
"""Convert resolved registry dependencies to GitHub's snapshot format."""
import datetime
import json
import os
import subprocess
import sys
from urllib.parse import quote

def snapshot(metadata, env):
    nodes = {n["id"]: n["deps"] for n in metadata["resolve"]["nodes"]}
    purls = {p["id"]: f'pkg:cargo/{quote(p["name"])}@{quote(p["version"])}'
             for p in metadata["packages"] if (p["source"] or "").startswith("registry+")}
    direct = {d["pkg"] for root in metadata["workspace_members"] for d in nodes[root]}
    graph = {purl: {"package_url": purl, "relationship": "direct" if i in direct else "indirect",
                    "dependencies": sorted({purls[d["pkg"]] for d in nodes[i] if d["pkg"] in purls})}
             for i, purl in sorted(purls.items())}
    if not graph:
        raise ValueError("no resolved registry packages")
    return {
        "version": 0, "sha": env["GITHUB_SHA"], "ref": env["GITHUB_REF"],
        "scanned": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "job": {"id": env["GITHUB_RUN_ID"], "correlator": "pilsner-cargo-all-targets"},
        "detector": {"name": "pilsner-cargo-metadata", "version": "1", "url": "https://github.com/SolidityFinance/Pilsner-Private"},
        "manifests": {"Cargo.lock": {"name": "Cargo.lock", "file": {"source_location": "Cargo.lock"}, "resolved": graph}}
    }

if __name__ == "__main__":
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--all-features", "--locked"]))
    json.dump(snapshot(metadata, os.environ), sys.stdout)
