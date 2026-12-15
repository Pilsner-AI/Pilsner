#!/usr/bin/env python3
"""Exercise provider CLI compatibility using only synthetic catalog executables."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost
from mcp_provider_journey import PRIVATE, PROBE


LS_FIELDS = {"provider", "label", "status", "enabled", "defaultMode", "modes"}


def exercise(binary, root):
    home = root / "home"
    home.mkdir(mode=0o700)
    fixture = root / "synthetic probe.py"
    draft = root / "replacement probe.py"
    sample, disabled, failed, missing = ("fxtcatalog", "fxtdisabled", "fxtfailed", "fxtmissing")
    names = (sample, disabled, failed, missing)
    logs = {name: root / f"{name}.log" for name in names}

    def replace_probe(source):
        draft.write_text(f"#!{sys.executable}\n{source}", encoding="utf-8")
        draft.chmod(0o700)
        draft.replace(fixture)

    replace_probe(PROBE)

    def profile(name):
        return {
            "adapter": "codex",
            "command": str(root / PRIVATE if name == missing else fixture),
            "probe": True,
            "disabled": name == disabled,
            "args": [PRIVATE],
            "env": {
                "PROBE_LOG": str(logs[name]),
                "PROBE_FAIL": "1" if name == failed else "0",
                "PRIVATE_ENV": PRIVATE,
            },
            "label": f"Fixture {name}",
            "modes": [{"id": "readonly", "label": "Read only"}],
            "defaultModeId": "readonly",
            "models": [{"id": "vendor/main", "description": "Local catalog model"}],
        }

    settings = {name: profile(name) for name in names}
    settings.update({name: {"disabled": True, "probe": False}
                     for name in ("claude", "codex", "copilot", "opencode", "pi", "omp")})
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "providers": settings,
    }), encoding="utf-8")
    env = {
        "PATH": os.defpath,
        "HOME": str(root),
        "TMPDIR": str(root),
        "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
    }

    def cli(*args, human=False, fail=False, native=False):
        mode = () if human else ("--json",)
        result = subprocess.run(
            [binary, "--home", home, *mode, "provider", *args],
            env=env, cwd=root, capture_output=True, text=True, timeout=45,
        )
        output = result.stdout + result.stderr
        if not native:
            for private in (PRIVATE, str(root), str(sys.executable), "PRIVATE_ENV", "PROBE_LOG"):
                assert private not in output, (args, output)
        if fail:
            assert result.returncode != 0, (args, output)
            return output
        assert result.returncode == 0, (args, output)
        return result.stdout if human else json.loads(result.stdout)

    def count_probes(name):
        return len(logs[name].read_text().splitlines()) if logs[name].exists() else 0

    def diagnostic(name, *statuses):
        report = cli("diagnostic", name.upper())
        assert set(report) == {"provider", "diagnostic"} and report["provider"] == name, report
        message = report["diagnostic"]
        assert isinstance(message, str) and name in message.lower(), report
        assert any(status in message.lower() for status in statuses), report
        return message

    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
        native = cli("list", native=True)
        assert set(native) == {"providers", "cwd", "generatedAt"}, native
        assert native["cwd"] == str(home) and native["generatedAt"], native
        entries = {row["provider"]: row for row in native["providers"]}
        assert set(names) <= entries.keys(), native
        assert entries[disabled]["enabled"] is False, entries[disabled]

        models = cli("models", sample.upper())
        assert models == [
            {
                "id": "vendor/main", "model": "Synthetic Main", "description": "Local catalog model",
                "thinkingOptionIds": ["medium"], "defaultThinkingOptionId": "medium",
                "thinkingOptions": "medium",
            },
            {
                "id": "vendor/basic", "model": "Synthetic Basic", "description": "",
                "thinkingOptionIds": [], "defaultThinkingOptionId": None, "thinkingOptions": "none",
            },
        ], models
        assert cli("models", sample, "--thinking") == models
        assert "Synthetic Main" in cli("models", sample, human=True)
        thinking = cli("models", sample.upper(), "--thinking", human=True)
        assert all(word in thinking.lower() for word in ("thinking", "medium", "none")), thinking
        assert logs[sample].read_text().splitlines() == [str(home)]
        for name in (disabled, failed, missing, "unconfigured-fixture"):
            cli("models", name.upper(), fail=True)

        rows = cli("ls")
        assert isinstance(rows, list) and all(set(row) == LS_FIELDS for row in rows), rows
        listed = {row["provider"]: row for row in rows}
        registered = listed[sample]
        assert registered["status"] == "available" and registered["enabled"] == "Enabled", registered
        assert registered["label"] == f"Fixture {sample}", registered
        assert registered["defaultMode"] == "readonly" and "Read only" in registered["modes"], registered
        assert listed[disabled]["status"] == "unavailable", listed[disabled]
        assert listed[disabled]["enabled"] == "Disabled" and count_probes(disabled) == 0
        assert listed[missing]["status"] == "unavailable", listed[missing]
        assert listed[failed]["status"] == "error" and count_probes(failed) > 0
        listings = cli("ls", human=True).lower()
        assert sample in listings and "available" in listings, listings

        available = diagnostic(sample, "available", "ready")
        assert available.strip() == cli("diagnostic", sample, human=True).strip()
        diagnostic(disabled, "disabled", "unavailable")
        diagnostic(failed, "error", "unavailable", "failed")
        diagnostic(missing, "unavailable", "not found", "missing")

        # Replacing the executable invalidates its probe stamp without waiting for the cache TTL.
        before = count_probes(sample)
        replace_probe(PROBE.replace('if os.environ.get("PROBE_FAIL") == "1":', "if True:"))
        assert cli("models", sample.upper(), "--thinking") == models
        assert count_probes(sample) == before + 1
        stale = {row["provider"]: row for row in cli("list", native=True)["providers"]}[sample]
        assert stale["models"] and stale.get("error"), stale
        report = diagnostic(sample, "failed")
        assert "Cache: Stale" in report and "Models: 2" in report, report
        assert count_probes(sample) == before + 1
        print("PASS: provider CLI rows, normalized IDs, diagnostics and cached model fallback")


if __name__ == "__main__":
    if len(sys.argv) != 2 or not Path(sys.argv[1]).is_absolute():
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-provider-cli-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
