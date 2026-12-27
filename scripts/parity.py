#!/usr/bin/env python3
"""Build the reviewable compatibility ledger from pristine pinned repositories."""
import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess

PINS = {
    "paseo": "78ce8ef31e010c3aaa8045b946b644d2a57e6db1",
    "hub": "8f090525dd0337d8de7155708d8340fd9be2c529",
    "relay": "74de39d0498525436fababc49868ddebac6f8d2e",
    "paseo-0.20.1": "ccec0727196aa4790a681349656ac01bdd51100e",
}
ROOT = Path(__file__).resolve().parents[1]
LEDGER = ROOT / "docs/parity.json"
STATES = {"inventoried", "designed", "implemented", "verified", "blocked", "excluded"}
# The first two require a plugin session. The remaining literals appear only
# inside plugin.notification.payload.open, not as standalone session messages.
PLUGIN_ONLY_WIRE = {
    "agent.timeline.append.request", "agent.timeline.append.response",
    "agent", "workspace", "screen",
}


def discover(base, previous):
    for repo, expected in PINS.items():
        actual = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=base/repo, text=True)
        if actual.strip() != expected:
            raise SystemExit(f"wrong baseline: {repo} {actual.strip()}")
    rows = {}

    def add(kind, label, path, test, target, exclude=False):
        name = label.strip()
        ref = str(path.relative_to(base))
        key = kind + "-" + sha256((ref + ":" + name).encode()).hexdigest()[:12].upper()
        prior = previous.get(key, {})
        rows[key] = dict(id=key, capability=name, source=ref, target=target,
                         status="excluded" if exclude else prior.get("status", "inventoried"),
                         test=prior.get("test", test), evidence=prior.get("evidence", []))

    p = base / "paseo"
    h = base / "hub"
    collections = p / "packages/protocol/src/sync/resources.ts"
    for prefix in re.findall(r'^\s*prefix: "([^"]+)"', collections.read_text(), re.M):
        for suffix in ("sync.request", "sync.response", "update"):
            add("WIRE", f"{prefix}.{suffix}", collections, "Cross-version codec roundtrip", "protocol")
    for kind, file, pattern, target, test in [
        ("WIRE", p/"packages/protocol/src/schedule/rpc-schemas.ts", r'type: z.literal\("(schedule/[^"]+)"\)', "protocol", "Cross-version codec roundtrip"),
        ("WIRE", p/"packages/protocol/src/messages.ts", r'type: z.literal\("([^"]+)"\)', "protocol", "Cross-version codec roundtrip"),
        ("WIRE", p/"packages/protocol/src/messages.ts", r'(?:agentSkillsRequest|agentSkillsStatusResponse|pluginIdRequest|pluginActionResponse)\(\s*"([^"]+)"', "protocol", "Cross-version codec roundtrip"),
        ("WIRE", p/"packages/protocol/src/tunnels.ts", r'type: z.literal\("([^"]+)"\)', "protocol", "Cross-version codec roundtrip"),
        ("WIRE", p/"packages/protocol/src/hosts.ts", r'type: z.literal\("([^"]+)"\)', "protocol", "Host directory, owned observation and routed connection contracts"),
        ("CAP", p/"packages/protocol/src/client-capabilities.ts", r'^\s+\w+: "([^"]+)"', "transport", "Old and new handshake"),
        ("TOOL", p/"packages/server/src/server/agent/tools/paseo-tools.ts", r'registerTool\(\s*"([^"]+)"', "mcp", "MCP list, scoped call and denied call"),
        ("BUNDLE", p/"packages/server/src/server/plugins/builtin/index.ts", r'^  "([^"]+)",', "providers/workspaces", "First-party path with plugin loading disabled"),
        ("HUB", h/"src/public-api/operation-manifest.ts", r'path: "(/api/[^"]+)"', "hub", "API contract, auth and idempotency"),
        ("SDK", p/"public-docs/sdk/reference.md", r'^#{2,3} (.+)', "sdk", "Consumer integration"),
        ("CONFIG", p/"public-docs/configuration.md", r'^#{2,3} (.+)', "configuration", "Configuration roundtrip"),
        ("CONFIG", p/"public-docs/configuration.md", r'(PASEO_[A-Z0-9_]+)', "configuration", "Legacy import and precedence"),
        ("STATE", p/"docs/data-model.md", r'^#{2,3} (.+)', "storage/migration", "Fresh, legacy and interrupted migration"),
        ("KEYS", p/"docs/keyboard-shortcuts.md", r'^#{2,3} (.+)', "workspace", "Shortcut routing on native and web"),
        ("DEPLOY", p/"docs/release.md", r'^## (.+)', "distribution", "Isolated release rehearsal"),
        ("RELAY", base/"relay/README.md", r'^## (.+)', "relay", "Two-node interoperability"),
    ]:
        for name in re.findall(pattern, file.read_text(), re.M):
            add(kind, name, file, test, target,
                "plugin" in name.lower() or (kind == "WIRE" and name in PLUGIN_ONLY_WIRE))
    # Worker-facing execution and session routes sit outside the public API manifest.
    for directory in ("agent-executions", "agent-sessions"):
        for path in sorted((h / "src/routes" / directory).rglob("*.ts")):
            for route in re.findall(r'createFileRoute\("([^"]+)"\)', path.read_text()):
                add("HUB", route, path, "Scoped access, delivery, revocation and recovery", "hub")
    tools = h / "src/execution-capabilities/outputs.ts"
    for tool in re.findall(r'(?:finishExecutionToolName = |^  name: )"([^"]+)"', tools.read_text(), re.M):
        add("HUB", tool, tools, "Discovery, arguments, authority and single completion", "hub")
    for kind, directory, glob, target, test in [
        ("UI", "packages/app/src/screens", "*.tsx", "workspace", "Interactive screen, keyboard, theme and viewport"),
        ("DESKTOP", "packages/desktop/src", "*.ts", "desktop", "Packaged desktop integration"),
        ("MOBILE", "packages/app/e2e/mobile", "*.mjs", "mobile", "Android and iOS scenario"),
        ("WEB", "packages/app/e2e/browser", "*.spec.ts", "workspace", "Browser scenario"),
        ("CLI", "packages/cli/src/commands", "*.ts", "cli", "Command line, stdout, stderr and exit code"),
        ("FRAME", "packages/protocol/src/binary-frames", "*.ts", "transport", "Golden frames and malformed input"),
        ("PROVIDER", "public-docs/supported-providers", "*.md", "providers", "Discovery, run, stream, cancel, resume"),
        ("TRIGGER", "public-docs/hub/triggers", "*.md", "hub", "Delivery, rejection, deduplication and recovery"),
    ]:
        folder = p / directory
        for path in sorted(folder.rglob(glob)):
            name = str(path.relative_to(folder))
            if ".test." in name or name.endswith(".d.ts"):
                continue
            excluded = ("plugin" in name.lower() and "builtin" not in name.lower()) or (
                kind == "WEB" and name == "sidebar-views.spec.ts"
            )
            add(kind, name, path, test, target, excluded)
            if kind == "CLI":
                for option in re.findall(r'(?:\.option|\.requiredOption|new Option)\(\s*"([^"]+)"', path.read_text()):
                    add("FLAG", name + ": " + option, path, test, target, excluded)
    return [rows[k] for k in sorted(rows)]


def validate(rows):
    if len({r["id"] for r in rows}) != len(rows):
        raise SystemExit("duplicate capability identity")
    for row in rows:
        if not all(row.get(k) for k in ("id", "capability", "target", "source", "test")):
            raise SystemExit(f"incomplete entry: {row}")
        if row["status"] not in STATES or (row["status"] == "verified" and not row["evidence"]):
            raise SystemExit(f"invalid evidence: {row['id']}")
        for proof in row.get("evidence", []):
            path = (ROOT / proof).resolve()
            if not path.is_relative_to(ROOT) or not path.is_file():
                raise SystemExit(f"missing evidence: {row['id']} -> {proof}")
    if sum(r["id"].startswith("BUNDLE-") for r in rows) != 20:
        raise SystemExit("all 20 bundled registrations must be represented")


def main():
    cli = argparse.ArgumentParser()
    cli.add_argument("--from-upstream", type=Path)
    cli.add_argument("--release", action="store_true")
    args = cli.parse_args()
    rows = json.loads(LEDGER.read_text()) if LEDGER.exists() else []
    if args.from_upstream:
        rows = discover(args.from_upstream, {r["id"]: r for r in rows})
        validate(rows)
        LEDGER.write_text(json.dumps(rows, indent=2, ensure_ascii=False) + "\n")
    validate(rows)
    print("Baseline surface counts:", dict(Counter(r["id"].split("-")[0] for r in rows)))
    print("Evidence:", dict(Counter(r["status"] for r in rows)))
    if args.release and any(r["status"] not in {"verified", "excluded"} for r in rows):
        raise SystemExit("release blocked: outstanding parity evidence")


if __name__ == "__main__":
    main()
