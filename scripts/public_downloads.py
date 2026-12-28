#!/usr/bin/env python3
"""Build the public site catalog from published Community release metadata."""
from pathlib import Path
import argparse
import json
import re
from urllib.error import HTTPError
import urllib.request

from release_rehearsal import Refusal, Version

REPO = "Pilsner-AI/Pilsner-Open-Open"
API = f"https://api.github.com/repos/{REPO}"
RELEASES = f"https://github.com/{REPO}/releases"


def fetch(path):
    # Deliberately anonymous: an installation token could make private assets visible.
    request = urllib.request.Request(API + path, headers={
        "Accept": "application/vnd.github+json",
        "User-Agent": "pilsner-public-downloads",
    })
    with urllib.request.urlopen(request, timeout=20) as reply:
        if reply.url != request.full_url:
            raise Refusal("unexpected GitHub release origin")
        data = reply.read(8 * 1024 * 1024 + 1)
    if len(data) > 8 * 1024 * 1024:
        raise Refusal("release catalog exceeds size limit")
    return json.loads(data)


def release_version(release, *, beta):
    tag = release.get("tag_name", "")
    if (release.get("draft") is not False or release.get("prerelease") is not beta
            or not release.get("published_at") or not tag.startswith("v")
            or release.get("html_url") != f"{RELEASES}/tag/{tag}"):
        raise Refusal("expected a published Community release")
    version = Version.parse(tag[1:])
    if bool(version.beta) != beta:
        raise Refusal("release tag and channel do not match")
    return version


def rows(release, version):
    result = []
    channel = "beta" if version.beta else "stable"
    for asset in release["assets"]:
        name = asset["name"]
        if not name.startswith("pilsner-") or not name.endswith((".dmg", ".tar.gz", ".exe", ".AppImage", ".apk")):
            continue
        digest = asset.get("digest") or ""
        if (not re.fullmatch(r"[a-zA-Z0-9._-]{1,180}", name)
                or asset["browser_download_url"] != f"{RELEASES}/download/v{version}/{name}"
                or asset.get("state") != "uploaded" or asset.get("size", 0) <= 0
                or not re.fullmatch("sha256:[0-9a-f]{64}", digest)):
            raise Refusal("download is missing its public URL, size or GitHub digest")
        result.append(f"{channel}\t{version}\t{name}\t{digest[7:]}\n")
    if not result:
        raise Refusal("the selected release has no downloadable builds")
    return sorted(result)


def catalog(get=fetch):
    repo = get("")
    if repo.get("private") is not False or repo.get("full_name") != REPO:
        raise Refusal("expected the public Community repository")
    try:
        latest = get("/releases/latest")
    except HTTPError as error:
        # GitHub returns 404 before the first stable release, even with public betas.
        if error.code != 404 or error.url != API + "/releases/latest":
            raise
        error.close()
        stable = None
        output = []
    else:
        stable = release_version(latest, beta=False)
        output = rows(latest, stable)
    betas = {}
    for release in get("/releases?per_page=100"):
        if release.get("draft"):
            continue
        if release.get("prerelease") is not True:
            if stable is None:
                raise Refusal("stable release and latest endpoint disagree")
            continue
        if not re.fullmatch(r"v\d+\.\d+\.\d+-beta\.\d+", release.get("tag_name", "")):
            continue
        candidate = release_version(release, beta=True)
        if stable is None or candidate.core > stable.core:
            betas[candidate] = release
    if betas:
        selected = max(betas, key=Version.rank)
        output.extend(rows(betas[selected], selected))
    if not output:
        raise Refusal("no published Pilsner builds")
    return "".join(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    path = parser.parse_args().output
    data = catalog()
    with path.open("x", encoding="ascii") as target:
        target.write(data)
