#!/usr/bin/env python3
"""Exercise local configuration against disposable homes and a loopback daemon."""
import fcntl
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost


SECRET = "disposable-config-secret"


def exercise(binary, root):
    home = root / "home"
    config = home / "config.json"
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root),
           "LANG": "C.UTF-8", "TOKIO_WORKER_THREADS": "2"}

    def call(*args, target=home, extra=None, fail=False, output=("--json",)):
        result = subprocess.run(
            [binary, "--home", target, *output, "daemon", "config", *args],
            env={**env, **(extra or {})}, capture_output=True, text=True, timeout=65,
        )
        assert SECRET not in result.stdout + result.stderr, result
        if fail:
            assert result.returncode == 1 and not result.stdout, result
            return json.loads(result.stderr)
        assert result.returncode == 0 and not result.stderr, result
        return json.loads(result.stdout) if output == ("--json",) else result.stdout

    def snapshot():
        return config.read_bytes(), config.stat().st_ino, config.stat().st_mtime_ns

    def live_codex():
        reply = subprocess.run(
            [binary, "--home", home, "--json", "provider", "list"],
            env=env, capture_output=True, text=True, check=True, timeout=65,
        )
        return next(row for row in json.loads(reply.stdout)["providers"] if row["provider"] == "codex")

    assert call("get") == {"source": "configured", "path": None, "set": True, "value": {}}
    assert call("get", "listen") == {
        "source": "configured", "path": "listen", "set": False, "value": None,
    }
    assert call("get", "providers..codex", fail=True)["error"]
    assert call("get", "__proto__", fail=True)["error"]
    assert call("set", "listen", "127.0.0.1:0", fail=True)["error"]
    assert call("get", "--host", f"ssh://{SECRET}", fail=True)["error"]
    assert call("set", "listen", "127.0.0.1:0",
                extra={"PILSNER_HOST": f"ws://{SECRET}"}, fail=True)["error"]
    assert not home.exists()

    home.mkdir(mode=0o700)
    password = root / f"{SECRET}-password"
    password.write_text(SECRET)
    config.write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "passwordFile": str(password),
        "providers": {"codex": {
            "label": "Keep this label",
            "env": {"SYNTHETIC_VALUE": SECRET, SECRET: "also hidden"},
            "args": ["--token", SECRET],
            "probeArgs": [SECRET],
        }},
        "forge": {"env": {"SYNTHETIC_VALUE": SECRET}, "allowNetwork": False},
        "voice": {"executable": sys.executable, "args": [SECRET]},
        "trustedWorkspaces": ["unchanged"],
    }))
    before = snapshot()
    whole = call("get")["value"]
    assert whole["passwordFile"] == "[redacted]"
    assert whole["forge"]["env"] == whole["voice"]["args"] == "[redacted]"
    for field in ("env", "args", "probeArgs"):
        assert whole["providers"]["codex"][field] == "[redacted]"
    for field in ("env.SYNTHETIC_VALUE", f"env.{SECRET}", "args.1", "probeArgs.0"):
        narrow = call("get", f"providers.codex.{field}")
        assert narrow["set"] and narrow["value"] == "[redacted]"
        assert narrow["path"].endswith(".[redacted]")
    assert call("get", "providers.codex.args.25")["set"] is False
    assert call("get", "listen", output=("--format", "yaml")).startswith("---\n")
    assert call("get", output=("--quiet",)) == "configuration\n"
    assert call("get", output=()) == json.dumps(call("get"), indent=2) + "\n"
    assert snapshot() == before and set(home.iterdir()) == {config}
    for launch in ({"PILSNER_AGENT_ID": "agent"}, {"PILSNER_WORKSPACE_ID": "workspace"},
                   {"PILSNER_AGENT_ID": ""}):
        assert call("set", "trustedWorkspaces", '["new"]', extra=launch, fail=True)["error"]
        assert call("unset", "trustedWorkspaces", extra=launch, fail=True)["error"]
        assert snapshot() == before and set(home.iterdir()) == {config}
    print("PASS: read-only inspection, local targeting, output formats, and nested redaction")

    result = call("set", "providers.codex.disabled", "true")
    assert result["status"] == "offline" and result["applied"] is False
    assert stat.S_IMODE(config.stat().st_mode) == 0o600
    saved = json.loads(config.read_text())
    assert saved["providers"]["codex"] == {
        **json.loads(before[0])["providers"]["codex"], "disabled": True,
    }
    assert {key: value for key, value in saved.items() if key != "providers"} == {
        key: value for key, value in json.loads(before[0]).items() if key != "providers"
    }
    assert call("set", "providers.codex.label", "false", "--string")["status"] == "offline"
    assert call("get", "providers.codex.label")["value"] == "false"
    assert call("set", "providers.codex.label", "unquoted")["status"] == "offline"
    assert call("set", "trustedWorkspaces", '["kept", "new"]')["status"] == "offline"
    assert call("get", "trustedWorkspaces.1")["value"] == "new"
    assert call("unset", "providers.codex.label")["status"] == "offline"
    assert call("get", "providers.codex.label")["set"] is False
    before = snapshot()
    assert call("unset", "providers.missing.label")["action"] == "unchanged"
    for field, value in (
        ("providers.codex.adapter", SECRET),
        ("listen", "0.0.0.0:0"),
        ("relayUrl", f"ws://{SECRET}@127.0.0.1:1234/ws"),
        ("forge.allowWrites", "true"),
        ("notAField", SECRET),
        ("listen.extra", "false"),
    ):
        assert call("set", field, value, fail=True)["error"]
        assert snapshot() == before
    assert not list(home.glob(".config-*.tmp"))

    lock = home / "config.lock"
    with lock.open("rb") as locked:
        fcntl.flock(locked, fcntl.LOCK_EX | fcntl.LOCK_NB)
        assert call("get", "listen")["set"]
        assert "Another process" in call("set", "listen", "127.0.0.1:9", fail=True)["error"]["message"]
        assert snapshot() == before
    lock.unlink()

    home.chmod(0o755)
    assert call("set", "listen", "127.0.0.1:9", fail=True)["error"]
    assert snapshot() == before and not lock.exists()
    home.chmod(0o700)
    outside = root / "outside.json"
    config.rename(outside)
    config.symlink_to(outside)
    assert call("get", fail=True)["error"]
    assert call("set", "listen", "127.0.0.1:9", fail=True)["error"]
    assert outside.read_bytes() == before[0]
    config.unlink()
    outside.rename(config)
    alias = root / "alias"
    alias.symlink_to(home, target_is_directory=True)
    assert call("get", target=alias, fail=True)["error"]
    assert call("set", "listen", "127.0.0.1:9", target=alias, fail=True)["error"]
    lock.unlink()
    lock.symlink_to(outside)
    assert call("set", "listen", "127.0.0.1:9", fail=True)["error"]
    assert snapshot() == before
    lock.unlink()
    print("PASS: typed edits, validation, atomic permissions, edit locking, and symlink refusal")

    with FixtureHost(binary, home, env) as daemon:
        endpoint = daemon.start()
        assert live_codex()["enabled"] is False
        result = call("set", "providers.codex.disabled", "false")
        assert result["status"] == "applied" and result["applied"] is True
        assert live_codex()["enabled"] is True
        result = call("set", "listen", "127.0.0.1:7")
        assert result["status"] == "restart_required" and result["applied"] is False
        assert json.loads(daemon.endpoint.read_text()) == endpoint
        assert call("get", "listen")["value"] == "127.0.0.1:7"

        # The configuration itself is valid, but the daemon cannot rebuild its
        # runtime settings while a separate data file contains invalid JSON.
        tunnel_config = home / "data/tunnel-profiles.json"
        tunnel_config.write_text(SECRET)
        result = call("set", "providers.codex.label", "saved despite failure", fail=True)
        assert result["status"] == "reload_failed" and result["action"] == "saved"
        assert result["error"]["code"] == "CONFIG_SAVED_RELOAD_FAILED"
        assert call("get", "providers.codex.label")["value"] == "saved despite failure"
        assert live_codex()["label"] != "saved despite failure"
        tunnel_config.unlink()

    # A stale endpoint without a held host lock does not get a reload attempt.
    daemon.endpoint.write_text(json.dumps(endpoint))
    assert call("set", "listen", "127.0.0.1:0")["status"] == "offline"
    print("PASS: real loopback reload, restart required, saved reload failure, and stale endpoint")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-daemon-config-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
