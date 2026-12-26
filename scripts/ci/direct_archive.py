#!/usr/bin/env python3
"""Populate a clean checkout from a verified GitHub source archive."""
import os
from pathlib import Path
import subprocess
import sys
import tarfile


def extract(archive: Path, root: Path) -> None:
    with tarfile.open(archive, "r:gz") as stream:
        members = stream.getmembers()
        top = members[0].name.split("/", 1)[0] if members else ""
        if not top or any(member.issym() or member.islnk() for member in members):
            raise ValueError("unsafe source archive")
        for member in members:
            parts = Path(member.name).parts
            if not parts or parts[0] != top or any(part in ("", ".", "..") for part in parts):
                raise ValueError("unsafe source archive path")
            relative = Path(*parts[1:])
            if not relative:
                continue
            target = root / relative
            if member.isdir():
                target.mkdir(mode=member.mode & 0o777, parents=True, exist_ok=True)
            elif member.isfile():
                target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
                source = stream.extractfile(member)
                if source is None:
                    raise ValueError("archive member has no data")
                target.write_bytes(source.read())
                os.chmod(target, member.mode & 0o777)
            else:
                raise ValueError("unsupported source archive member")


def main() -> None:
    if len(sys.argv) != 3:
        raise SystemExit("usage: direct_archive.py ARCHIVE ROOT")
    archive, root = Path(sys.argv[1]), Path(sys.argv[2]).resolve()
    extract(archive, root)
    subprocess.run(["git", "config", "user.name", "Pilsner-CI"], cwd=root, check=True)
    subprocess.run(["git", "config", "user.email", "ci@pilsner.invalid"], cwd=root, check=True)
    subprocess.run(["git", "add", "-A"], cwd=root, check=True)
    subprocess.run(["git", "commit", "-qm", "direct-archive"], cwd=root, check=True)


if __name__ == "__main__":
    main()
