#!/usr/bin/env python3
"""Populate a partial clone from a GitHub source archive, without extracting paths."""
import hashlib
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile


def import_blobs(revision, archive):
    if not re.fullmatch("[0-9a-f]{40}", revision):
        raise ValueError("Expected a full commit ID")
    tree = subprocess.check_output(["git", "ls-tree", "-rz", revision])
    expected = {}
    for entry in tree.rstrip(b"\0").split(b"\0"):
        header, path = entry.split(b"\t", 1)
        mode, kind, oid = header.split()
        if kind != b"blob" or mode not in (b"100644", b"100755"):
            raise ValueError("Archive checkout requires regular source files")
        expected[path] = oid

    # Let Git create a pack; archive names, modes and timestamps never become
    # checkout instructions. Only the independently fetched tree controls them.
    written = set()
    budget = 256 * 1024 * 1024
    with tempfile.TemporaryFile(dir=".git") as stream:
        with tarfile.open(archive, "r|gz") as source:
            for entry in source:
                if entry.isdir():
                    continue
                path = entry.name.partition("/")[2].encode("utf-8", "surrogateescape")
                oid = expected.pop(path, None)
                if not oid or not entry.isfile() or not 0 <= entry.size <= min(budget, 64 * 1024 * 1024):
                    raise ValueError("Unexpected archive entry")
                budget -= entry.size
                data = source.extractfile(entry).read()
                digest = hashlib.sha1(b"blob %d\0" % len(data), usedforsecurity=False)
                digest.update(data)
                if digest.hexdigest().encode() != oid:
                    raise ValueError("Source file differs from the requested Git tree")
                if oid not in written:
                    stream.write(b"blob\ndata %d\n" % len(data))
                    stream.write(data)
                    stream.write(b"\n")
                    written.add(oid)
        if expected:
            raise ValueError("Incomplete source archive")
        stream.write(b"done\n")
        stream.seek(0)
        subprocess.run(["git", "fast-import", "--quiet", "--done"], stdin=stream, check=True)
    print(f"Verified {len(written)} distinct blobs against {revision}")


if __name__ == "__main__":
    import_blobs(sys.argv[1], Path(sys.argv[2]))
