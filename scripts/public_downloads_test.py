#!/usr/bin/env python3
"""Exercise the public GitHub-to-renderer boundary without network access."""
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from urllib.error import HTTPError

from public_downloads import API, REPO, RELEASES, Refusal, catalog
from release_rehearsal import CHANGELOGS, entries, validate_pair


def release(tag, *, draft=False):
    name = f"pilsner-linux-x86_64-{tag}-beefcafe.tar.gz"
    return {"published_at": "2026-12-01", "draft": draft, "prerelease": "-" in tag,
            "tag_name": f"v{tag}", "html_url": f"{RELEASES}/tag/v{tag}", "assets": [{
                "name": name, "size": 1024, "digest": "sha256:" + "a" * 64,
                "browser_download_url": f"{RELEASES}/download/v{tag}/{name}", "state": "uploaded",
            }]}


def gather(stable, others, *, private=False):
    return catalog({"": {"private": private, "full_name": REPO},
                    "/releases/latest": stable, "/releases?per_page=100": others}.__getitem__)


def first_beta(releases, status=404):
    def get(path):
        if path == "/releases/latest":
            raise HTTPError(API + path, status, "no latest release", {}, None)
        return {"": {"private": False, "full_name": REPO},
                "/releases?per_page=100": releases}[path]
    return catalog(get)


def main(exporter, output):
    english, translated = (Path(name).read_text() for name in CHANGELOGS)
    planned = [item.version for item in entries(english)]
    assert planned and planned == [item.version for item in entries(translated)]
    for version in planned:
        validate_pair(english, translated, version)
    future = [release("1.3.0-beta.3"), release("1.3.0-beta.11"),
              release("2.0.0-beta.1", draft=True), release("1.0.0-beta.2")]
    stable = release("1.2.3")
    beta_only = first_beta(future)
    assert len(beta_only.splitlines()) == 1 and beta_only.startswith("beta\t1.3.0-beta.11\t")
    for inconsistent in ([], [stable, *future], [future[2]]):
        try:
            first_beta(inconsistent)
        except Refusal:
            continue
        raise AssertionError("missing or inconsistent latest release")
    try:
        first_beta(future, status=403)
    except HTTPError as error:
        assert error.code == 403
    else:
        raise AssertionError("authorization failure mistaken for a beta-only repository")
    fixture = gather(stable, future)
    assert len(fixture.splitlines()) == 2 and "1.3.0-beta.11" in fixture
    promoted = gather(release("1.3.0"), future)
    assert "beta" not in promoted
    assert gather(stable, []) == fixture.splitlines(keepends=True)[0]
    for field, invalid in [("digest", ""), ("state", "pending"), ("size", 0),
                           ("browser_download_url", "https://example.invalid/file")]:
        bad = release("1.2.3")
        bad["assets"][0][field] = invalid
        try:
            gather(bad, [])
        except Refusal:
            continue
        raise AssertionError(field)
    for item, private in [(stable, True), (future[0], False), (release("1.2.3", draft=True), False)]:
        try:
            gather(item, [], private=private)
        except Refusal:
            continue
        raise AssertionError("accepted private, beta or draft stable metadata")
    with TemporaryDirectory(dir=output.parent) as work:
        work = Path(work)
        source = work / "release.tsv"
        def render(data, dest):
            source.write_text(data)
            return subprocess.run([exporter, dest, "--releases", source], capture_output=True)
        for malformed in [fixture + fixture, fixture.replace("1.2.3", "../private"),
                          fixture.replace("beefcafe", "bad?ref"), fixture.replace("1.2.3", "01.2.3"),
                          fixture.replace("a" * 64, "<script>"), fixture.replace("linux", "private")]:
            assert render(malformed, work / "invalid").returncode != 0
            assert not (work / "invalid").exists()
        assert render(promoted, work / "stable").returncode == 0
        assert 'data-release="beta"' not in (work / "stable/public/download.html").read_text()
        current = next(v for v in planned if v.beta is None)
        render(gather(release(str(current)), []), work / "known").check_returncode()
        public = work / "known/public"
        group = f"release-{current.core[0]}.{current.core[1]}"
        assert f'href="changelog.html#{group}"' in (public / "download.html").read_text()
        assert (public / "changelog.html").read_text().count(f'id="{group}"') == 1
        preview = output.with_name(output.name + "-beta-only")
        render(beta_only, preview).check_returncode()
        html = (preview / "public/download.html").read_text()
        assert 'Stable qualification is in progress. The public beta below is ready to install.' in html
        assert '<section data-release="stable" aria-label="Stable releases" hidden>' in html
        assert '<section data-release="beta" aria-label="Beta releases">' in html
        render(fixture, output).check_returncode()
    print("PASS: latest stable, newest eligible beta, promotion, private/draft refusal and strict assets")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
