#!/usr/bin/env python3
"""Exercise the provider MCP tools with local synthetic catalog processes."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost


TOOL_NAMES = {"list_providers", "list_profiles", "list_models", "inspect_provider"}
PRIVATE = "synthetic-private-catalog-token"
PROBE = r"""
import json
import os
from pathlib import Path
import sys

with Path(os.environ["PROBE_LOG"]).open("a") as log:
    print(Path.cwd(), file=log)
if os.environ.get("PROBE_FAIL") == "1":
    print(os.environ["PRIVATE_ENV"], file=sys.stderr)
    sys.exit(1)

for line in sys.stdin:
    msg = json.loads(line)
    method = msg["method"]
    if method == "initialized":
        continue
    if method == "initialize":
        result = {}
    elif method == "model/list":
        result = {"data": [
            {
                "id": "vendor/main",
                "displayName": "Synthetic Main",
                "isDefault": True,
                "contextWindow": 64000,
                "defaultReasoningEffort": "medium",
                "supportedReasoningEfforts": [{"reasoningEffort": "medium"}],
                "serviceTiers": [
                    {"id": "fast", "name": "Fast", "description": "Synthetic speed"}
                ],
            },
            {"id": "vendor/basic", "displayName": "Synthetic Basic"},
        ]}
    elif method == "collaborationMode/list":
        result = {"data": [{"mode": "default"}, {"mode": "plan"}]}
    else:
        sys.exit(2)
    print(json.dumps({"id": msg["id"], "result": result}), flush=True)
"""


def exercise(binary: Path, root: Path) -> None:
    mcp = binary.with_name("pilsner-mcp")
    assert mcp.is_file(), "Build pilsner-mcp alongside the CLI before running"
    home = root / "home"
    cwd = root / "workspace one"
    other = root / "workspace two"
    foreign = root / "unregistered"
    home.mkdir(mode=0o700)
    for path in (cwd, other, foreign):
        path.mkdir()
    probe = root / "probe.py"
    probe.write_text(f"#!{sys.executable}\n{PROBE}", encoding="utf-8")
    probe.chmod(0o700)
    names = ("synthetic", "other", "disabled", "failed", "missing")
    logs = {name: root / f"{name}.log" for name in names}

    def profile(name):
        return {
            "adapter": "codex",
            "command": str(root / PRIVATE if name == "missing" else probe),
            "probe": True,
            "disabled": name == "disabled",
            "args": [PRIVATE],
            "env": {
                "PROBE_LOG": str(logs[name]),
                "PROBE_FAIL": "1" if name == "failed" else "0",
                "PRIVATE_ENV": PRIVATE,
            },
            "label": f"Fixture {name}",
            "description": "Synthetic provider catalog",
            "modes": [{"id": "readonly", "label": "Read only"}],
        }

    providers = {n: profile(n) for n in names}
    providers["synthetic"]["models"] = [{"id": "vendor/main", "aliases": ["review-alias"]}]
    providers["other"]["models"] = [{"id": "vendor/main", "aliases": ["other-default"]}]
    providers["other"]["defaultModel"] = "other-default"
    (home / "config.json").write_text(
        json.dumps({"listen": "127.0.0.1:0", "providers": providers}),
        encoding="utf-8",
    )
    env = {
        "PATH": os.defpath,
        "HOME": str(root),
        "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
    }

    def cli(*args):
        process = subprocess.run(
            [binary, "--home", home, "--json", *args],
            env=env,
            capture_output=True,
            text=True,
            timeout=25,
        )
        assert process.returncode == 0, (args, process.stderr)
        return json.loads(process.stdout)

    def rpc(method, params, workspace=None, protocol="2025-06-18"):
        requests = [
            {
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": protocol,
                    "capabilities": {},
                    "clientInfo": {"name": "provider-fixture", "version": "1"},
                },
            },
            {"method": "notifications/initialized"},
            {"id": 2, "method": method, "params": params},
        ]
        process = subprocess.run(
            [mcp, "--home", home, "--cli", binary]
            + (["--workspace-id", workspace] if workspace else []),
            input="".join(
                json.dumps({"jsonrpc": "2.0", **request}) + "\n" for request in requests
            ),
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        assert process.returncode == 0, process.stderr
        assert PRIVATE not in process.stdout
        replies = [json.loads(line) for line in process.stdout.splitlines()]
        assert [reply["id"] for reply in replies] == [1, 2], replies
        assert replies[0]["result"]["protocolVersion"] == protocol, replies[0]
        return replies[1]

    def call(name, /, *, fail=False, workspace=None, **args):
        reply = rpc("tools/call", {"name": name, "arguments": args}, workspace)
        if fail:
            assert "error" in reply or reply.get("result", {}).get("isError") is True, (
                name, args, reply
            )
            return
        result = reply["result"]
        assert not result["isError"], (name, args, reply)
        data = result["structuredContent"]
        assert json.loads(result["content"][0]["text"]) == data
        return data

    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
        workspace = cli("workspace", "create", cwd)["id"]
        cli("workspace", "create", other)
        orphan = cli("workspace", "create", foreign)["id"]
        cli("workspace", "archive", orphan)

        tools = rpc("tools/list", {})["result"]["tools"]
        found = [tool for tool in tools if tool["name"] in TOOL_NAMES]
        assert len(found) == len(TOOL_NAMES)
        assert all(tool["annotations"]["readOnlyHint"] for tool in found)
        assert not any(path.exists() for path in logs.values())

        assert call("list_profiles") == {"profiles": []}
        call("list_profiles", fail=True, provider="synthetic")
        config_path = home / "config.json"
        config = json.loads(config_path.read_text())
        reviewer = {"id": "review", "name": "Review", "provider": "synthetic",
                    "model": "vendor/main", "modeId": "readonly", "notes": "Review local changes",
                    "featureValues": {"plan_mode": True}, "thinkingOptionId": "medium"}
        alternate = {"id": "second", "name": "Second", "provider": "synthetic"}
        other_default = {"id": "other", "name": "Other", "provider": "other"}
        basic = {"id": "basic", "name": "Basic", "provider": "synthetic", "model": "vendor/basic"}
        alias = {**reviewer, "id": "alias", "name": "Alias", "model": "review-alias"}
        disabled = {"id": "off", "name": "Off", "provider": "disabled", "model": "vendor/main"}
        config["agentProfiles"] = [reviewer, alternate, other_default, basic, alias, disabled]
        config_path.write_text(json.dumps(config))
        assert cli("daemon", "reload")["reloaded"]
        source = home / "data/usage-sources.json"
        source.write_text(json.dumps({"version": 1, "accounts": [
            {"source": "codex", "provider": "synthetic", "key": "work", "label": "Work",
             "fixture": {"email": PRIVATE, "rate_limit": {"primary_window": {"used_percent": 22}}}},
            {"source": "codex", "provider": "other", "key": "private", "agentId": "other",
             "label": PRIVATE, "fixture": {}},
            {"source": "openrouter-host", "provider": "synthetic", "key": "main",
             "models": ["vendor/main"], "fixture": {"data": {"usage_daily": 3}}},
            {"source": "openrouter-host", "provider": "synthetic", "key": "basic",
             "models": ["vendor/basic"], "fixture": {"data": {"usage_daily": 8}}},
            {"source": "openrouter-host", "provider": "other", "key": "other",
             "models": ["vendor/main"], "fixture": {"data": {"usage_daily": 17}}},
            {"source": "openrouter-host", "provider": "disabled", "key": "off",
             "models": ["vendor/main"], "label": PRIVATE, "fixture": {}},
        ]}))
        bundles = call("list_profiles")
        profiles = bundles["profiles"]
        assert [p["id"] for p in profiles] == ["review", "second", "other", "basic", "alias", "off"]
        assert profiles[0]["options"] == {"plan_mode": True} and "featureValues" not in profiles[0]
        assert [p.get("usageReportIds") for p in profiles] == [
            ["codex:work", "openrouter-host:main"],
            ["codex:work"],
            ["openrouter-host:other"],
            ["codex:work", "openrouter-host:basic"],
            ["codex:work", "openrouter-host:main"],
            None,
        ]
        assert profiles[2].get("model") is None and profiles[4]["model"] == "review-alias"
        assert profiles[5] == disabled
        usage = bundles["usage"]
        assert set(usage) == {"codex:work", "openrouter-host:main", "openrouter-host:basic",
                              "openrouter-host:other"}
        assert usage["codex:work"]["windows"][0]["usedPct"] == 22
        for key, spent in [("main", 3), ("basic", 8), ("other", 17)]:
            assert usage[f"openrouter-host:{key}"]["balances"][0]["used"] == spent
        assert not any(path.exists() for path in logs.values())
        for bad in [reviewer, {**alternate, "id": "third", "env": {"TOKEN": PRIVATE}}]:
            config_path.write_text(json.dumps({**config, "agentProfiles": [reviewer, bad]}))
            assert subprocess.run([binary, "--home", home, "--json", "daemon", "reload"],
                                  capture_output=True, env=env, timeout=30).returncode != 0
            assert call("list_profiles") == bundles
        config_path.write_text(json.dumps(config))
        source.write_text("not json")
        profiles_only = call("list_profiles")
        assert "usage" not in profiles_only and len(profiles_only["profiles"]) == 6
        assert not any("usageReportIds" in p for p in profiles_only["profiles"])
        source.unlink()
        assert not any(path.exists() for path in logs.values())

        models = call("list_models", provider="synthetic")
        assert set(models) == {"provider", "models"} and models["provider"] == "synthetic"
        assert all(m["provider"] == "synthetic" for m in models["models"])
        assert [m["id"] for m in models["models"]] == ["vendor/main", "vendor/basic"]
        main = models["models"][0]
        assert main["contextWindowMaxTokens"] == 64000
        assert main["defaultThinkingOptionId"] == "medium"
        assert main["thinkingOptions"] == [{"id": "medium", "label": "medium"}]
        assert logs["synthetic"].read_text().splitlines() == [str(home)]
        assert not any(logs[n].exists() for n in names[1:])

        for bad in ("", "synthetic/", "missing", "unknown", "disabled"):
            call("inspect_provider", provider=bad, workspace=workspace, fail=True)
        call("list_models", provider="disabled", fail=True)
        call("list_models", provider="missing", fail=True)
        call("list_models", provider="unknown", fail=True)
        call("inspect_provider", provider="synthetic", fail=True)
        call("inspect_provider", provider="synthetic", cwd=str(other), workspace=workspace, fail=True)
        call("inspect_provider", provider="synthetic", workspace=orphan, fail=True)
        call("inspect_provider", provider="synthetic", cwd=str(root), fail=True)
        call("inspect_provider", provider="synthetic", cwd="relative", fail=True)
        call("inspect_provider", provider="synthetic", workspace=workspace,
             settings={"features": {"service_tier": [PRIVATE]}}, fail=True)
        assert logs["synthetic"].read_text().splitlines() == [str(home)]

        result = call(
            "inspect_provider", provider="synthetic/vendor/main", workspace=workspace,
            settings={"modeId": "readonly", "thinkingOptionId": "medium",
                      "features": {"service_tier": "fast", "plan_mode": True}},
        )
        assert set(result) == {
            "provider", "label", "description", "enabled", "status", "modes",
            "selectedModel", "features",
        }
        assert result["provider"] == "synthetic" and result["status"] == "available"
        assert result["selectedModel"] == "vendor/main" and result["enabled"]
        assert result["modes"] == [{"id": "readonly", "label": "Read only"}]
        features = {f["id"]: f for f in result["features"]}
        assert features["plan_mode"]["value"] is True
        assert features["service_tier"]["value"] == "fast"
        assert [item["id"] for item in features["service_tier"]["options"]] == ["default", "fast"]

        override = call(
            "inspect_provider", provider="synthetic/vendor/main", cwd=str(cwd),
            settings={"model": "vendor/basic"},
        )
        assert override["selectedModel"] == "vendor/basic"
        assert [f["id"] for f in override["features"]] == ["plan_mode"]
        default = call("inspect_provider", provider="synthetic", workspace=workspace, cwd=str(cwd))
        assert default["selectedModel"] is None
        assert {f["id"]: f["value"] for f in default["features"]} == {
            "plan_mode": False, "service_tier": "default",
        }
        assert logs["synthetic"].read_text().splitlines() == [str(home), str(cwd)]
        assert not logs["other"].exists()

        summaries = {p["id"]: p for p in call("list_providers")["providers"]}
        assert summaries["synthetic"] == {
            "id": "synthetic", "label": "Fixture synthetic",
            "description": "Synthetic provider catalog", "enabled": True,
            "status": "available", "modes": [{"id": "readonly", "label": "Read only"}],
        }
        assert summaries["disabled"]["status"] == "unavailable"
        assert summaries["disabled"]["enabled"] is False and not logs["disabled"].exists()
        assert summaries["other"]["status"] == "available", (
            summaries["other"], logs["other"].exists(),
        )
        assert logs["other"].read_text().splitlines() == [str(home)]
        assert summaries["failed"]["status"] == "error"
        assert summaries["failed"]["error"] == "Provider catalog refresh failed"
        assert summaries["missing"]["error"] == "Provider executable not found"
        legacy = rpc("tools/call", {
            "name": "list_models", "arguments": {"provider": "synthetic"},
        }, protocol="2024-11-05")["result"]
        assert "structuredContent" not in legacy
        assert json.loads(legacy["content"][0]["text"]) == models
        print("PASS: provider MCP summaries, model-scoped profile usage, selective probes, draft features and redaction")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-mcp-provider-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
