#!/usr/bin/env python3
"""Read-only source and changelog checks for an offline release rehearsal."""
import argparse
from dataclasses import dataclass
from datetime import date
import json
from pathlib import Path
import re
import subprocess


PIN = "78ce8ef31e010c3aaa8045b946b644d2a57e6db1"
VERSION = r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-beta\.([1-9]\d*))?"
HEADING = re.compile(rf"^## ({VERSION}) - (\d{{4}}-\d{{2}}-\d{{2}})$")
SECTIONS = ("Breaking", "Security", "Added", "Improved", "Changed", "Plugins", "Fixed")
TRANSLATIONS = ("\u7834\u574f\u6027\u53d8\u66f4", "\u5b89\u5168", "\u65b0\u589e",
                "\u6539\u8fdb", "\u53d8\u66f4", "\u63d2\u4ef6", "\u4fee\u590d")
CHANGELOGS = ("CHANGELOG.md", "CHANGELOG.zh-CN.md")
MODES = ("stable", "beta", "next-beta", "promote", "hotfix")
SHA = re.compile(r"[a-f0-9]{40,64}")
PR = re.compile(r"\(#([1-9]\d*)\)$")
ATTRIBUTION = re.compile(
    r" \(("
    r"\[#[1-9]\d*\]\(https://github\.com/[\w.-]+/[\w.-]+/pull/[1-9]\d*\)"
    r"(?:, \[#[1-9]\d*\]\(https://github\.com/[\w.-]+/[\w.-]+/pull/[1-9]\d*\))*"
    r") by ("
    r"\[@[A-Za-z0-9-]+\]\(https://github\.com/[A-Za-z0-9-]+\)"
    r"(?:, \[@[A-Za-z0-9-]+\]\(https://github\.com/[A-Za-z0-9-]+\))*"
    r")\)$"
)
LINK = re.compile(r"\[[^\]]+\]\((https://[^)\s]+)\)")
CHECKS = ("source-review", "changelog-review", "format", "lint", "typecheck",
          "release-branch-ci", "desktop-packages", "dependency-audit")


class Refusal(ValueError):
    """Input that cannot be approved from the available local evidence."""


def git(repo, *args):
    try:
        return subprocess.run(
            ["git", "-c", "core.hooksPath=/dev/null", "-C", str(repo), *args],
            capture_output=True, text=True, timeout=20, check=True,
        ).stdout.rstrip("\n")
    except subprocess.CalledProcessError as error:
        raise Refusal(error.stderr.strip() or "Git rejected the requested state") from error


@dataclass(frozen=True)
class Version:
    core: tuple[int, int, int]
    beta: int | None = None

    @classmethod
    def parse(cls, value):
        match = re.fullmatch(VERSION, value, re.ASCII)
        if match is None:
            raise Refusal(f"invalid release version: {value}")
        major, minor, patch, beta = match.groups()
        return cls((int(major), int(minor), int(patch)), int(beta) if beta else None)

    def __str__(self):
        base = ".".join(map(str, self.core))
        return base if self.beta is None else f"{base}-beta.{self.beta}"

    def rank(self):
        return (*self.core, self.beta is None, self.beta or 0)


def target_version(mode, impact, previous, base):
    if mode not in MODES or previous.beta is not None or impact not in ("patch", "minor"):
        raise Refusal("provide a previous stable and a reviewed patch or minor classification")
    if mode in ("next-beta", "promote"):
        if base is None or base.beta is None:
            raise Refusal("a follow-up or promotion must start at a beta tag")
        if base.core <= previous.core:
            raise Refusal("the stable version was taken; continue on the next unused beta line")
        return Version(base.core, base.beta + 1 if mode == "next-beta" else None)
    if mode == "hotfix" and (impact != "patch" or base != previous):
        raise Refusal("a stable hotfix is a patch from the selected stable tag")
    major, minor, patch = previous.core
    core = (major, minor + 1, 0) if impact == "minor" else (major, minor, patch + 1)
    return Version(core, 1 if mode == "beta" else None)


def commit(repo, ref):
    value = git(repo, "rev-parse", "--verify", "--end-of-options", f"{ref}^{{commit}}")
    if not SHA.fullmatch(value):
        raise Refusal("ref did not resolve to one commit")
    return value


def tag_commit(repo, version):
    return commit(repo, f"refs/tags/v{version}")


def inventory(repo, base, main):
    rows = git(repo, "log", "--reverse", "--cherry-pick", "--right-only", "--no-merges",
               "--format=%H%x09%s", f"{base}...{main}")
    return [dict(zip(("commit", "subject"), line.split("\t", 1), strict=True))
            for line in rows.splitlines()]


def plan(repo, mode, previous, main_ref, impact, *, base_version=None, approved=()):
    previous = Version.parse(previous)
    main = commit(repo, main_ref)
    stable = tag_commit(repo, previous)
    if mode in ("next-beta", "promote", "hotfix"):
        if base_version is None:
            raise Refusal("select an existing release tag")
        selected = Version.parse(base_version)
        base = tag_commit(repo, selected)
    elif base_version is None:
        selected, base = None, main
    else:
        raise Refusal("direct releases capture the selected main commit")
    version = target_version(mode, impact, previous, selected)
    if git(repo, "tag", "--list", f"v{version}"):
        raise Refusal(f"version v{version} already has an immutable tag")
    available = inventory(repo, base, main)
    candidates = {row["commit"] for row in available}
    selected_commits = set(approved)
    if len(selected_commits) != len(approved) or not selected_commits <= candidates:
        raise Refusal("approved commits must be unique full IDs from the release inventory")
    if mode == "promote" and selected_commits:
        raise Refusal("promotion carries the tested product commit; cut a new beta to add changes")
    return {
        "mode": mode, "version": str(version), "previousStable": stable,
        "base": base, "main": main, "releaseBranch": f"release/v{version}",
        "reconcileBranch": f"reconcile/v{version}",
        "include": [row for row in available if row["commit"] in selected_commits],
        "defer": [row for row in available if row["commit"] not in selected_commits],
        "publishingEnabled": False,
    }


@dataclass(frozen=True)
class Entry:
    version: Version
    day: date
    body: str

    @property
    def heading(self):
        return f"## {self.version} - {self.day.isoformat()}"

    def markdown(self):
        return f"{self.heading}\n\n{self.body.rstrip()}\n"


def entries(markdown):
    found = []
    for line in markdown.splitlines():
        if line.startswith("## "):
            match = HEADING.fullmatch(line)
            if not match:
                raise Refusal(f"malformed release heading: {line}")
            try:
                day = date.fromisoformat(match[6])
            except ValueError as error:
                raise Refusal(f"invalid release date: {line}") from error
            found.append((Version.parse(match[1]), day, []))
        elif found:
            found[-1][2].append(line)
    result = [Entry(version, day, "\n".join(body).strip()) for version, day, body in found]
    versions = [item.version for item in result]
    if len(set(versions)) != len(versions) or versions != sorted(versions, key=Version.rank, reverse=True):
        raise Refusal("release entries must be unique and newest first")
    # Earlier notes in the active beta series stay readable after an upgrade.
    # Ordering above determines the current entry; publication selects one beta.
    if len({version.core for version in versions if version.beta is not None}) > 1:
        raise Refusal("keep one current beta series")
    return result


def structure(entry, *, localized=False, owner="Pilsner-AI/Pilsner"):
    allowed = TRANSLATIONS if localized else SECTIONS
    layout = [(None, [])]
    seen_prs = set()
    for line in entry.body.splitlines():
        if not line.strip():
            continue
        if line.startswith("### "):
            title = line[4:]
            if title not in allowed:
                raise Refusal(f"unknown section: {title}")
            index = allowed.index(title)
            if layout[-1][0] is not None and index <= layout[-1][0]:
                raise Refusal("sections must follow release order")
            layout.append((index, []))
            continue
        if not line.startswith("- ") or len(line) > 900:
            raise Refusal("write one line per change; put instructions in product docs")
        bullet = line[2:]
        attribution = ATTRIBUTION.search(bullet)
        content = bullet[:attribution.start()] if attribution else bullet
        if len(content) > 170 or content.rstrip("*").endswith((".", "\u3002")):
            raise Refusal("use a concise bullet without a final period")
        urls = LINK.findall(bullet)
        if attribution:
            pr_links, author_links = map(LINK.findall, attribution.groups())
            expected = f"https://github.com/{owner}/pull/"
            if any(not url.startswith(expected) for url in pr_links):
                raise Refusal("attribution must point to the release repository")
            actual_links = re.findall(r"\[#(\d+)\]\([^)]+/pull/(\d+)\)", attribution[1])
            linked_users = re.findall(r"\[@([A-Za-z0-9-]+)\]\([^)]+/([A-Za-z0-9-]+)\)", attribution[2])
            if (any(a != b for a, b in actual_links + linked_users)
                    or len(set(author_links)) != len(author_links)):
                raise Refusal("attribution link text must match its URL and authors must be unique")
            if layout[-1][0] is not None:
                if seen_prs.intersection(pr_links) or len(set(pr_links)) != len(pr_links):
                    raise Refusal("attribute each PR once in the detailed sections")
                seen_prs.update(pr_links)
        elif re.search(r"\[#[0-9]+\]|\[@", bullet):
            raise Refusal("format PR and contributor attribution together")
        layout[-1][1].append(urls)
    if not layout[0][1] or len(layout) < 2 or any(not bullets for _, bullets in layout):
        raise Refusal("write highlights followed by nonempty ordered sections")
    return layout, {url.rsplit("/", 1)[1] for url in seen_prs}


def validate_pair(english, chinese, version, expected_prs=None, *, owner="Pilsner-AI/Pilsner"):
    results = [next((entry for entry in entries(document) if entry.version == version), None)
               for document in (english, chinese)]
    left, right = results
    if left is None or right is None or left.heading != right.heading:
        raise Refusal("English and Chinese entries must share the exact version and date")
    lshape, credited = structure(left, owner=owner)
    rshape, _ = structure(right, localized=True, owner=owner)
    if lshape != rshape:
        raise Refusal("translation must preserve the highlight, section, bullet, and link structure")
    if expected_prs is not None and not credited <= set(expected_prs):
        raise Refusal("changelog credits a PR outside the resolved stable-to-source range")
    return left, right


def sync_entry(source, target):
    items = [item for item in entries(target)
             if item.version != source.version and not (item.version.core == source.version.core
                                                        and item.version.beta is not None)]
    items.append(source)
    items.sort(key=lambda item: item.version.rank(), reverse=True)
    header = target.split("\n## ", 1)[0].strip()
    return header + "\n\n" + "\n".join(item.markdown() for item in items)


def notes(entry):
    highlights, details = entry.body.split("\n### ", 1)
    return (highlights.rstrip() + "\n\n<details>\n<summary>All changes</summary>\n\n"
            + "### " + details.rstrip() + "\n\n</details>\n")


def validate_changelog_commit(repo, source, changelog):
    changed = git(repo, "diff", "--name-only", f"{source}..{changelog}").splitlines()
    if set(changed) != set(CHANGELOGS):
        raise Refusal("the changelog commit must change both language files and no product files")
    if git(repo, "rev-parse", f"{changelog}^") != source:
        raise Refusal("review the release source before creating its independent changelog commit")


def patch_id(repo, revision):
    patch = git(repo, "show", "--format=", "--binary", "--no-ext-diff", "--no-textconv", revision)
    parsed = subprocess.run(["git", "patch-id", "--verbatim"], input=patch + "\n",
                            capture_output=True, text=True, timeout=20, check=True).stdout.split()
    return parsed[0] if parsed else None


def validate_source(repo, details, source):
    base = details["base"]
    lineage = git(repo, "rev-list", "--reverse", "--first-parent", f"{base}..{source}").splitlines()
    approved = [item["commit"] for item in details["include"]]
    if len(lineage) != len(approved):
        raise Refusal("release source must contain just the captured base and approved patches")
    parent = base
    for actual, planned in zip(lineage, approved, strict=True):
        parents = git(repo, "rev-list", "--parents", "-n", "1", actual).split()
        expected_patch = patch_id(repo, planned)
        if parents != [actual, parent] or expected_patch is None or patch_id(repo, actual) != expected_patch:
            raise Refusal("release source does not match an approved patch in main order")
        parent = actual
    if parent != source:
        raise Refusal("release source must descend from the captured base")


def release_notes(repo, details, source, changelog):
    source, changelog = commit(repo, source), commit(repo, changelog)
    validate_source(repo, details, source)
    validate_changelog_commit(repo, source, changelog)
    previous = details["previousStable"]
    available = inventory(repo, previous, source)
    pr_numbers = {match[1] for row in available if (match := PR.search(row["subject"]))}
    language = [git(repo, "show", f"{changelog}:{path}") for path in CHANGELOGS]
    left, right = validate_pair(*language, Version.parse(details["version"]), pr_numbers)
    return left, right, notes(left)


def reconcile(repo, releases, onto):
    onto = commit(repo, onto)
    return {path: sync_entry(entry, git(repo, "show", f"{onto}:{path}"))
            for path, entry in zip(CHANGELOGS, releases, strict=True)}


def rehearsal_gates(mode, prepared_commit, check_records):
    required = set(CHECKS)
    if mode in ("beta", "next-beta"):
        required.remove("source-review")
    missing = sorted(name for name in required
                     if check_records.get(name) != {"commit": prepared_commit, "status": "pass"})
    return {"preparationComplete": not missing, "missing": missing,
            "publishingEnabled": False, "productionQualified": False}


def retry_plan(repo, version, target):
    candidate = Version.parse(version)
    source = tag_commit(repo, candidate)
    if target == "npm":
        return {"action": "rerun-on-immutable-tag", "tag": f"v{version}", "commit": source}
    if target == "docker":
        return {"action": "rerun-docker-only", "version": version, "commit": source}
    if target not in ("desktop", "desktop-linux", "desktop-macos", "desktop-windows", "android"):
        raise Refusal("unknown retry target")
    return {"action": "retry-build-only", "ref": f"{target}-v{version}",
            "commit": source, "releaseTagUnchanged": True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repository", type=Path)
    parser.add_argument("mode", choices=MODES)
    parser.add_argument("--previous", required=True)
    parser.add_argument("--main-ref", default="refs/heads/main")
    parser.add_argument("--impact", required=True, choices=("patch", "minor"))
    parser.add_argument("--base")
    parser.add_argument("--approve", action="append", default=[])
    parser.add_argument("--source", help="prepared source commit before the changelog commit")
    parser.add_argument("--changelog", help="the isolated bilingual changelog commit")
    parser.add_argument("--onto", help="emit both reconciled files for this commit, without writing them")
    args = parser.parse_args()
    if bool(args.source) != bool(args.changelog) or (args.onto and not args.changelog):
        parser.error("--source and --changelog are required together and for --onto")
    try:
        result = plan(args.repository, args.mode, args.previous, args.main_ref,
                      args.impact, base_version=args.base, approved=args.approve)
        if args.source:
            left, right, body = release_notes(args.repository, result, args.source, args.changelog)
            result["notes"] = body
            if args.onto:
                result["reconciled"] = reconcile(args.repository, [left, right], args.onto)
    except Refusal as error:
        parser.exit(1, f"rehearsal refused: {error}\n")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
