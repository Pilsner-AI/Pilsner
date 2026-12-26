#!/usr/bin/env python3
"""Download a codeload archive with resumable HTTP ranges and bounded retries."""
import gzip
from http.client import IncompleteRead
import os
from pathlib import Path
import re
import sys
import time
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

MAX_BYTES = 256 * 1024 * 1024
ATTEMPTS = 16
CHUNK = 1024 * 1024
TIMEOUT = 30
URL = re.compile(r"https://codeload\.github\.com/[A-Za-z0-9.%_/?=~:+&-]+\Z")


def validate_gzip(path: Path) -> None:
    # Consume the stream so truncation and checksum errors are detected before publish.
    with gzip.open(path, "rb") as archive:
        consumed = 0
        while chunk := archive.read(CHUNK):
            consumed += len(chunk)
            if consumed > MAX_BYTES * 8:
                raise ValueError("archive expands beyond size limit")


def download(url: str, output: Path) -> None:
    if not URL.fullmatch(url):
        raise ValueError("unexpected archive URL")
    output.parent.mkdir(mode=0o700, exist_ok=True)
    temporary = output.with_name(output.name + ".partial")
    offset = temporary.stat().st_size if temporary.exists() else 0
    total = None
    for attempt in range(ATTEMPTS):
        if offset > MAX_BYTES:
            raise ValueError("archive exceeds size limit")
        headers = {"Range": f"bytes={offset}-"} if offset else {}
        try:
            with urlopen(Request(url, headers=headers), timeout=TIMEOUT) as response:
                status = getattr(response, "status", response.getcode())
                if offset and status != 206:
                    if status == 200:
                        # Some codeload edges ignore Range. A full response is
                        # safe only after discarding the incomplete partial.
                        temporary.unlink(missing_ok=True)
                        offset = 0
                        total = None
                        continue
                    raise ValueError("archive server did not honor range")
                if status == 206:
                    match = re.match(r"bytes (\d+)-(\d+)/(\d+)", response.headers.get("Content-Range", ""))
                    if not match or int(match.group(1)) != offset:
                        raise ValueError("archive range mismatch")
                    total = int(match.group(3))
                elif status == 200:
                    total = int(response.headers.get("Content-Length", "0")) or None
                with temporary.open("ab") as stream:
                    while True:
                        chunk = response.read(CHUNK)
                        if not chunk:
                            break
                        stream.write(chunk)
                        offset += len(chunk)
                        if offset > MAX_BYTES:
                            raise ValueError("archive exceeds size limit")
                    stream.flush()
                    os.fsync(stream.fileno())
            if (total is not None and offset >= total) or total is None:
                if total is not None and offset != total:
                    raise ValueError("archive length mismatch")
                validate_gzip(temporary)
                os.replace(temporary, output)
                return
        except (gzip.BadGzipFile, EOFError, ValueError) as error:
            if isinstance(error, ValueError) and str(error) in {
                "unexpected archive URL",
                "archive exceeds size limit",
                "archive server did not honor range",
                "archive range mismatch",
                "archive length mismatch",
                "archive expands beyond size limit",
            }:
                raise
            temporary.unlink(missing_ok=True)
            offset = 0
            total = None
        except IncompleteRead as error:
            if error.partial:
                with temporary.open("ab") as stream:
                    stream.write(error.partial)
                    stream.flush()
                    os.fsync(stream.fileno())
                offset += len(error.partial)
                if offset > MAX_BYTES:
                    raise ValueError("archive exceeds size limit") from error
            if attempt + 1 == ATTEMPTS:
                raise RuntimeError("archive transfer did not complete") from error
        except HTTPError as error:
            if error.code in (404, 410):
                raise RuntimeError("archive URL expired") from error
            if attempt + 1 == ATTEMPTS:
                raise RuntimeError("archive transfer did not complete") from error
        except (URLError, TimeoutError, OSError) as error:
            if attempt + 1 == ATTEMPTS:
                raise RuntimeError("archive transfer did not complete") from error
        time.sleep(min(2.0, 0.1 * (attempt + 1)))
    raise RuntimeError("archive transfer did not complete")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: download_archive.py OUTPUT")
    value = sys.stdin.read().strip()
    download(value, Path(sys.argv[1]))
