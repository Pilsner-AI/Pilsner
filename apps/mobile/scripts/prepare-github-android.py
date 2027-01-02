#!/usr/bin/env python3
"""Prepare a locally generated Pilsner GitHub Android project for unsigned Gradle packaging."""
import argparse
from pathlib import Path
import re
import xml.etree.ElementTree as ET

PACKAGE = "app.pilsner.mobile.github"
A = "{http://schemas.android.com/apk/res/android}"
RELEASE = re.compile(r"(?m)^([ \t]*release[ \t]*\{[ \t]*\n(?:[ \t]*//[^\n]*\n)*)"
                     r"[ \t]*signingConfig[ \t]+signingConfigs\.debug[ \t]*\n")


def transform(gradle, manifest):
    if not re.search(r"(?m)^\s*applicationId ['\"]" + re.escape(PACKAGE) + r"['\"]\s*$", gradle):
        raise ValueError("Expected the separate GitHub application ID")
    updated_gradle, count = RELEASE.subn(r"\1", gradle)
    if count != 1:
        raise ValueError("Unexpected release signing template; run local prebuild on a fresh staging directory")
    old = 'android:scheme="exp+pilsner"'
    new = 'android:scheme="exp+pilsner-github"'
    if manifest.count(old) != 1:
        raise ValueError("Expected exactly one generated Expo URI scheme")
    updated_manifest = manifest.replace(old, new)
    root = ET.fromstring(updated_manifest)
    app = root.find("application")
    if app is None or app.get(A + "allowBackup") != "false":
        raise ValueError("Expected Android backups to be disabled")
    schemes = {entry.get(A + "scheme") for entry in app.findall(".//intent-filter/data")}
    if not {"pilsner-github", "exp+pilsner-github"} <= schemes or {"pilsner", "exp+pilsner"} & schemes:
        raise ValueError("GitHub schemes must be isolated from Play")
    return updated_gradle, updated_manifest


def prepare(android):
    gradle = android / "app/build.gradle"
    manifest = android / "app/src/main/AndroidManifest.xml"
    inputs = (gradle, manifest)
    if any(item.is_symlink() or not item.is_file() for item in inputs):
        raise ValueError("Expected two regular generated native files")
    if (android / "app/google-services.json").exists():
        raise ValueError("Do not reuse a Firebase project in this GitHub variant")
    updated = transform(gradle.read_text(), manifest.read_text())
    for path, value in zip(inputs, updated):
        path.write_text(value)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("android", type=Path, help="fresh locally generated Android project")
    args = parser.parse_args()
    try:
        prepare(args.android)
    except (OSError, ValueError, ET.ParseError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
