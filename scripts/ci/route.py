#!/usr/bin/env python3
"""Select CI jobs from an immutable Git diff; run everything if the base is unavailable."""
import argparse
import json
import re
import subprocess
from pathlib import Path

FLAGS = ("core", "web", "export", "packages", "billing_web", "enterprise_web")
PRIVATE = ("enterprise", "managed-host", "issuer", "billing")


def select(paths):
    result = {flag: False for flag in FLAGS}
    private = set()

    def enable(*flags):
        result.update(dict.fromkeys(flags, True))

    for path in paths:
        if path in {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml"} or path.startswith(
            (".github/workflows/", "scripts/ci/")
        ):
            return everything()
        if path.startswith("crates/"):
            enable("core", "web", "export")
            private.add("managed-host")
            if path.endswith("/Cargo.toml") or path in {
                "crates/cli/src/main.rs", "crates/hub/src/main.rs", "crates/relay/src/main.rs",
            }:
                enable("packages")
        elif path.startswith("tools/mobile-push-adapter/"):
            enable("core", "export")
        elif path.startswith("tests/"):
            enable("core", "export")
            if path.startswith("tests/sdk_") or path in {
                "tests/paired_route_wire_journey.py",
                "tests/index_journey.py", "tests/project_suggestions_journey.py",
                "tests/project_suggestions_claude_journey.py",
                "tests/project_clone_journey.py",
                "tests/cli_deadlines.py", "tests/rewind_provider.py",
                "tests/mcp_voice_journey.py", "tests/dictation_journey.py",
                "tests/live_voice_journey.py", "tests/mcp_fixture.py",
                "tests/home_recovery_journey.py", "tests/home_recovery_wire.mjs",
                "tests/schedule_wire_journey.py",
            }:
                enable("web")
        elif path.startswith(("apps/", "sdk/")):
            enable("web", "export")
        elif path.startswith("enterprise-host/"):
            private.add("managed-host")
            if path.endswith((".toml", ".lock")) or path.endswith("/main.rs"):
                enable("packages")
        elif path.startswith("enterprise/"):
            private.update(PRIVATE)
            if path.startswith(("enterprise/src/", "enterprise/web/", "enterprise/tests/fleet_console")) or path.endswith((".toml", ".lock")):
                enable("enterprise_web")
            if path.endswith((".toml", ".lock")) or path.endswith("/main.rs"):
                enable("packages")
        elif path.startswith("commercial/issuer/") or path == "scripts/fulfillment_worker.py":
            private.update(("issuer", "billing"))
        elif path.startswith(("commercial/billing/", "commercial/site/")):
            enable("billing_web")
            private.add("billing")
        elif path in {"CHANGELOG.md", "CHANGELOG.zh-CN.md"}:
            enable("billing_web", "export")
        elif path in {"scripts/public_downloads.py", "scripts/public_downloads_test.py"}:
            enable("billing_web")
        elif path.startswith("deploy/"):
            enable("packages")
            if path.startswith("deploy/community/"):
                enable("export")
        elif path in {"LICENSE", "LICENSE-APACHE", "NOTICE"}:
            enable("export", "packages")
        elif path.startswith("docs/") or path in {"README.md", "scripts/parity.py"}:
            enable("core")
        elif path == "scripts/community.py":
            enable("export", "packages")
        elif path == ".github/dependabot.yml":
            enable("packages")
        elif path not in {".gitignore", "AGENTS.md", "scripts/cargo_snapshot.py"}:
            return everything()
    result["private"] = [value for value in PRIVATE if value in private]
    return result


def everything():
    return {**dict.fromkeys(FLAGS, True), "private": list(PRIVATE)}


def changed(base, head):
    if not base or not re.fullmatch(r"[0-9a-f]{40}", base) or base == "0" * 40:
        return None
    if not re.fullmatch(r"[0-9a-f]{40}", head):
        raise ValueError("Expected a 40-digit Git head SHA")
    process = subprocess.run(
        ["git", "diff", "--name-only", "--no-renames", "-z", base, head, "--"],
        capture_output=True,
        check=False,
    )
    return process.stdout.decode("utf-8", "surrogateescape").split("\0")[:-1] if process.returncode == 0 else None


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--base")
    parser.add_argument("--head", required=True)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    paths = changed(args.base, args.head)
    result = everything() if paths is None else select(paths)
    for name, value in result.items():
        line = f"{name}={json.dumps(value, separators=(',', ':'))}\n"
        print(line, end="")
        if args.output:
            with args.output.open("a", encoding="utf-8") as stream:
                stream.write(line)


if __name__ == "__main__":
    main()
