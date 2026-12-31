#!/usr/bin/env python3
"""Create one reproducible public source root commit without importing private Git history."""
import argparse
import hashlib
import os
from pathlib import Path
import re
import subprocess
import tempfile
import tomllib

from community import ALLOW, FORBIDDEN, git


def tree_entries(data):
    entries = {}
    for row in data.split(b"\0"):
        if not row:
            continue
        meta, raw = row.split(b"\t", 1)
        name = raw.decode()
        mode, kind, oid = meta.split()
        if (mode not in (b"100644", b"100755") or kind != b"blob"
                or any(c in name for c in "\r\n\t\\")
                or set(Path(name).parts) & FORBIDDEN or name in entries):
            raise SystemExit(f"Unexpected public source tree entry: {name!r}")
        entries[name] = (mode, oid)
    return entries


def prepare(export, output, ref):
    export = export.resolve(strict=True)
    if output.exists() or output.is_symlink() or not output.parent.is_dir():
        raise SystemExit("Choose a fresh repository path under an existing directory")
    if output.resolve().is_relative_to(export):
        raise SystemExit("Keep the repository outside the verified export")
    revision = git("rev-parse", "--verify", "--end-of-options", ref + "^{commit}").decode().strip()
    source = tree_entries(git("ls-tree", "-rz", revision, "--", *ALLOW))
    stamp = git("show", "-s", "--format=%ct", revision).decode().strip()
    checksum = "SOURCE.sha256"
    if not {"Cargo.toml", "LICENSE", "LICENSE-APACHE", "NOTICE", "Cargo.lock", "README.md"} <= source.keys():
        raise SystemExit("Incomplete source selection")
    actual = set()
    for path in export.rglob("*"):
        if path.is_symlink() or not (path.is_file() or path.is_dir()):
            raise SystemExit(f"Refusing special file {path.relative_to(export)}")
        if path.is_file():
            actual.add(path.relative_to(export).as_posix())
    if actual != source.keys() | {checksum}:
        raise SystemExit("Export paths differ from the allowlisted revision")
    manifest = b"".join(
        f"{hashlib.sha256((export / name).read_bytes()).hexdigest()}  {name}\n".encode()
        for name in sorted(source)
    )
    if (export / checksum).read_bytes() != manifest:
        raise SystemExit("Export checksum mismatch")
    version = tomllib.loads((export / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    if not re.fullmatch(r"\d+\.\d+\.\d+(?:-beta\.\d+)?", version):
        raise SystemExit("Invalid public source release version")
    env = {k: os.environ[k] for k in ("PATH", "TMPDIR", "LANG") if k in os.environ}
    env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1", GIT_ATTR_NOSYSTEM="1")
    for role in ("AUTHOR", "COMMITTER"):
        env[f"GIT_{role}_NAME"] = "pilsner-ai-internal-development[bot]"
        env[f"GIT_{role}_EMAIL"] = "369487866+pilsner-ai-internal-development[bot]@users.noreply.github.com"
        env[f"GIT_{role}_DATE"] = f"@{stamp} +0000"
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        bare = Path(tmp).resolve() / "community.git"
        subprocess.run(["git", "init", "--quiet", "--bare", "--initial-branch=main", str(bare)],
                       env=env, check=True, cwd=tmp)

        def isolated(*args, data=None):
            return subprocess.check_output(
                ["git", f"--git-dir={bare}", f"--work-tree={export}", "-c", "core.hooksPath=/dev/null",
                 "-c", "core.autocrlf=false", *args], cwd=export, env=env, input=data)

        isolated("add", "--force", "--all", "--", ".")
        tree = isolated("write-tree").decode().strip()
        built = tree_entries(isolated("ls-tree", "-rz", tree))
        source[checksum] = (b"100644", isolated("hash-object", "--stdin", data=manifest).strip())
        if source != built:
            raise SystemExit("Staged file bytes or executable modes differ from the allowlisted revision")
        root = isolated("commit-tree", tree, "-m", f"Pilsner {version}").decode().strip()
        isolated("update-ref", "refs/heads/main", root, "")
        if isolated("rev-list", "--all", "--parents").decode().split() != [root]:
            raise SystemExit("Unexpected parent or reference in public source history")
        isolated("fsck", "--strict", "--no-reflogs")
        bare.rename(output)
    print(f"public source {version}: {root}, tree {tree}, {len(built)} files, no parents")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("export", type=Path)
    parser.add_argument("repository", type=Path)
    parser.add_argument("--ref", required=True)
    args = parser.parse_args()
    prepare(args.export, args.repository, args.ref)
