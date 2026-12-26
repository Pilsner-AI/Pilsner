#!/usr/bin/env python3
"""Reuse only file bytes that match this job's independently fetched Git tree."""
import hashlib
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile


MAX_BLOB = 64 * 1024 * 1024
MAX_TOTAL = 256 * 1024 * 1024
OID = re.compile(rb"[0-9a-f]{40}")


def tree(revision):
    if not re.fullmatch("[0-9a-f]{40}", revision):
        raise ValueError("Full SHA required")
    result = {}
    for entry in subprocess.check_output(["git", "ls-tree", "-rz", revision]).split(b"\0"):
        if not entry:
            continue
        header, path = entry.split(b"\t", 1)
        mode, kind, oid = header.split()
        if not OID.fullmatch(oid) or mode not in (b"100644", b"100755") or kind != b"blob":
            raise ValueError("Unexpected Git tree entry")
        if any(part in (b"", b".", b"..", b".git") for part in path.split(b"/")):
            raise ValueError("Unsafe source path")
        result.setdefault(oid, os.fsdecode(path))
    return result


def read_regular(base, path, remaining):
    # Do not follow symlinks or open devices in a previous runner workspace.
    try:
        folder = os.open(base, os.O_RDONLY | os.O_NOFOLLOW | os.O_DIRECTORY)
        try:
            *dirs, name = path.split("/")
            for part in dirs:
                child = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=folder)
                os.close(folder)
                folder = child
            info = os.stat(name, dir_fd=folder, follow_symlinks=False)
            if not stat.S_ISREG(info.st_mode) or info.st_size > min(remaining, MAX_BLOB):
                return None
            fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=folder)
            with os.fdopen(fd, "rb") as source:
                actual = os.fstat(fd)
                if not os.path.samestat(info, actual):
                    return None
                data = source.read(info.st_size + 1)
                return data if len(data) == info.st_size else None
        finally:
            os.close(folder)
    except OSError:
        return None


def matches(oid, data):
    if data is None:
        return False
    digest = hashlib.sha1(b"blob %d\0" % len(data), usedforsecurity=False)
    digest.update(data)
    return digest.hexdigest().encode() == oid


def restore(entries, workspace, cache):
    """Create a pack of verified content, never importing refs or configuration."""
    budget = MAX_TOTAL
    hits = 0
    missing = []
    with tempfile.TemporaryFile(dir=".git") as pack:
        for oid, path in entries.items():
            data = read_regular(cache, oid.decode(), budget) if cache else None
            if not matches(oid, data):
                data = read_regular(workspace, path, budget) if workspace else None
                if not matches(oid, data):
                    missing.append(oid)
                    continue
            budget -= len(data)
            hits += 1
            pack.write(b"blob\ndata %d\n" % len(data))
            pack.write(data)
            pack.write(b"\n")
        if hits:
            pack.write(b"done\n")
            pack.seek(0)
            subprocess.run(["git", "fast-import", "--quiet", "--done"], stdin=pack, check=True)
    print(f"Reused {hits}/{len(entries)} verified blobs ({MAX_TOTAL - budget} bytes)", flush=True)
    Path(".git/missing-blobs").write_bytes(b"".join(oid + b"\n" for oid in missing))


def save(entries, cache):
    if not cache:
        return
    cache.mkdir(mode=0o700, exist_ok=True)
    if cache.is_symlink() or not cache.is_dir():
        raise ValueError("Invalid cache root")
    budget = MAX_TOTAL
    added = 0
    for oid, path in entries.items():
        dest = cache / oid.decode()
        if matches(oid, read_regular(cache, dest.name, budget)):
            continue
        data = read_regular(".", path, budget)
        if not matches(oid, data):
            continue
        budget -= len(data)
        with tempfile.NamedTemporaryFile(dir=cache, delete=False) as f:
            f.write(data)
        os.replace(f.name, dest)
        added += 1
    # Each runner owns one cache, with reads possible from partial clones.
    # Do not prune from a sparse job or while updating a PR.
    if not Path(".git/info/sparse-checkout").exists():
        for path in cache.iterdir():
            name = os.fsencode(path.name)
            if OID.fullmatch(name) and name not in entries:
                path.unlink(missing_ok=True)
    print(f"Saved {added} new verified source blobs", flush=True)


def main():
    action, revision = sys.argv[1:]
    entries = tree(revision)
    tool_root = os.environ.get("RUNNER_TOOL_CACHE")
    repo_id = os.environ.get("GITHUB_REPOSITORY_ID", "")
    cache = None
    if tool_root and Path(tool_root).is_absolute() and re.fullmatch("[0-9]+", repo_id):
        cache = Path(tool_root) / ("pilsner-blobs-v1-" + repo_id)
    if action == "restore":
        restore(entries, os.environ.get("GITHUB_WORKSPACE"), cache)
    elif action == "save" and os.environ.get("GITHUB_REF") == "refs/heads/main":
        save(entries, cache)
    else:
        raise ValueError("Unsupported source cache operation")


if __name__ == "__main__":
    main()
