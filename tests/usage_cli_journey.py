#!/usr/bin/env python3
"""Exercise account quota commands over the local host and a synthetic wire peer."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost

PRIVATE = "private-fixture-account-data"
REPORT_ID = "fixture.source:work.account"
FIXTURE_REPORT = {
    "id": REPORT_ID, "sourceId": "fixture.source", "sourceLabel": "Fixture", "account": {},
    "fetchedAt": "2026-10-09T12:06:00Z",
    "report": {"status": "error", "error": "Rate limited", "retryAt": "2026-10-09T12:11:00Z"},
    "loginErrors": [{"harness": "Fixture CLI", "report": {"status": "unavailable", "problem": {
        "kind": "rejected", "status": 401, "refreshedBy": "fixture login",
    }}}],
    "lastSuccessful": {"fetchedAt": "2026-10-09T12:00:00Z", "report": {
        "status": "available", "planLabel": "Pro",
        "windows": [
            {"id": "week", "label": "Weekly", "usedPct": None, "remainingPct": 0,
             "runsOutAt": "2026-10-09T16:00:00Z", "shortfallPct": 4.25},
        ],
        "balances": [{"id": "credit", "label": "Credit", "used": 0, "remaining": 2.5, "unit": "usd"}],
        "details": [{"id": "tier", "label": "Tier", "value": "Fixture tier"}],
    }},
}

SSH_PEER = r"""
import json
import os
import sys

def send(value):
    data = json.dumps(value).encode()
    sys.stdout.buffer.write(len(data).to_bytes(4, "big") + data)
    sys.stdout.buffer.flush()

def frame(kind, **payload):
    send({"type": "session", "message": {"type": kind, "payload": payload}})

fixture = json.loads(os.environ["USAGE_FIXTURE_REPORT"])
mode = os.environ["USAGE_FIXTURE_MODE"]
features = {"providerUsageList": True}
if mode != "older":
    features["usageSources"] = True
send({"type": "pilsner.ssh.ready", "version": 1, "serverInfo": {
    "status": "server_info", "serverId": "usage-fixture", "features": features,
}})
while data := sys.stdin.buffer.read(4):
    assert len(data) == 4
    req = json.loads(sys.stdin.buffer.read(int.from_bytes(data, "big")))
    assert req["type"] == "session"
    query = req["message"]
    assert query["type"] == "usage.list_reports.request"
    request_id = query.pop("requestId")
    del query["type"]
    with open(os.environ["USAGE_QUERY_LOG"], "a") as log:
        print(json.dumps(query), file=log)
    if mode == "denied":
        frame("rpc_error", requestId=request_id, error="Usage is not authorized for this session.")
        continue
    # A different request's completion must never end this command.
    frame("usage.list_reports.response", requestId="unrelated", error="Unrelated failure")
    if mode != "target-only" or query.get("reportIds") == [fixture["id"]]:
        if not query.get("reportIds") or fixture["id"] in query["reportIds"]:
            frame("usage.list_reports.update", requestId=request_id, report=fixture)
    frame("usage.list_reports.response", requestId=request_id, error=None)
"""

PI_FIXTURE = r"""
import json
import sys

def emit(value):
    print(json.dumps(value), flush=True)

for line in sys.stdin:
    query = json.loads(line)
    kind = query["type"]
    emit({"type": "response", "id": query["id"], "command": kind, "success": True, "data": {}})
    if kind == "prompt":
        emit({"type": "agent_end", "messages": [{"role": "assistant", "stopReason": "stop"}]})
"""

ANTIGRAVITY_FIXTURE = r"""
import json
import os
from pathlib import Path
import sys

home = Path(os.environ["HOME"])
assert Path.cwd() == home
assert sys.argv[1:] == ["-p", "/usage", "--output-format", "json"]
assert sys.stdin.buffer.read(1) == b""
with (home / "antigravity-calls.jsonl").open("a") as calls:
    print(json.dumps(sys.argv[1:]), file=calls)
mode = (home / "antigravity-mode").read_text()
if mode == "malformed":
    print(PRIVATE)
    sys.exit(0)
if mode == "failed":
    print(PRIVATE)
    print(PRIVATE, file=sys.stderr)
    sys.exit(1)
print(PRIVATE, file=sys.stderr)
print(json.dumps({"status": "SUCCESS", "response": PRIVATE, "command": {
    "name": "usage", "data": {"groups": [{"name": "Example Models", "buckets": [
        {"id": "week", "name": "Weekly Limit Remaining", "window": "weekly",
         "remaining_fraction": 0.25, "reset_time": "2027-01-08T00:00:00Z"},
    ]}]},
}}))
"""


def exercise_export_accounts(home, structured, error, call):
    executable = home / "synthetic-agy"
    executable.write_text(f"#!{sys.executable}\nPRIVATE = {PRIVATE!r}\n{ANTIGRAVITY_FIXTURE}",
                          encoding="utf-8")
    executable.chmod(0o700)
    calls = home / "antigravity-calls.jsonl"
    mode = home / "antigravity-mode"
    mode.write_text("success", encoding="utf-8")
    source = home / "data/usage-sources.json"
    config = json.loads(source.read_text(encoding="utf-8"))
    antigravity = {"source": "antigravity", "key": "command", "manual": True,
                   "cli": {"executable": str(executable)}}
    config["accounts"].extend([
        antigravity,
        {"source": "muse", "key": "export", "fixture": {"usage": {
            "tier": "Fixture Pro", "observedAtMs": 1798761600123,
            "window": {"windowDurationMins": 300, "usedPercent": 0, "resetsAtMs": 1798779600000},
            "weekly": {"usedPercent": 75, "resetsAtMs": 1799366400000},
            "email": PRIVATE,
        }}},
    ])
    report_id = "antigravity:command"
    inspect = ("usage", "inspect", report_id)
    source.chmod(0o600)
    antigravity["manual"] = False
    source.write_text(json.dumps(config), encoding="utf-8")
    assert "Invalid usage account configuration" in error(*inspect, "--refresh")["message"]
    antigravity["manual"] = True
    source.write_text(json.dumps(config), encoding="utf-8")
    source.chmod(0o644)
    assert "private owner usage configuration" in error(*inspect, "--refresh")["message"]
    assert not calls.exists()
    source.chmod(0o600)

    before_refresh = {row["id"]: row for row in structured("usage", "ls")}
    muse = before_refresh["muse:export"]
    assert muse["sourceLabel"] == "Muse Code"
    assert muse["report"]["planLabel"] == "Fixture Pro"
    assert muse["report"]["observedAt"] == "2027-01-01T00:00:00.123Z"
    assert [(w["shortLabel"], w["usedPct"]) for w in muse["report"]["windows"]] == [
        ("5h", 0), ("wk", 75),
    ]
    assert before_refresh[report_id]["refresh"] == "manual"
    assert before_refresh[report_id]["report"]["status"] == "not_fetched"
    broad = {row["id"]: row for row in structured("usage", "ls", "--refresh")}
    assert broad[report_id] == before_refresh[report_id]
    assert not calls.exists()

    latest = structured(*inspect, "--refresh")
    assert latest["report"]["status"] == "available"
    weekly, = latest["report"]["windows"]
    assert weekly["usedPct"] == 75 and weekly["resetsAt"] == "2027-01-08T00:00:00.000Z"
    assert structured(*inspect) == latest
    assert [json.loads(line) for line in calls.read_text().splitlines()] == [
        ["-p", "/usage", "--output-format", "json"],
    ]
    for failed_mode, message in [
        ("malformed", "Antigravity CLI usage output is not valid JSON."),
        ("failed", "Antigravity CLI usage command failed."),
    ]:
        mode.write_text(failed_mode, encoding="utf-8")
        failed = structured(*inspect, "--refresh")
        assert failed["report"] == {"status": "error", "error": message}
        assert failed["lastSuccessful"] == {
            "fetchedAt": latest["successfulAt"], "report": latest["report"],
        }
        assert structured(*inspect) == failed
        detail = call(*inspect)
        assert "Retained usage:" in detail and "75% used" in detail
    assert len(calls.read_text().splitlines()) == 3


def exercise_native_codex(home, structured, error):
    source = home / "data/usage-sources.json"
    config = json.loads(source.read_text(encoding="utf-8"))
    env_name = "PILSNER_USAGE_TEST_CODEX_UNSET_80"
    account = {"source": "codex", "key": "native", "manual": True,
               "native": {"tokenEnv": env_name}}
    config["accounts"].append(account)

    def write_config():
        source.write_text(json.dumps(config), encoding="utf-8")

    write_config()
    inspect = ("usage", "inspect", "codex:native")
    pending = structured(*inspect)
    assert pending["sourceId"] == "codex" and pending["refresh"] == "manual"
    assert pending["report"] == {"status": "not_fetched"}
    failed = structured(*inspect, "--refresh")
    assert failed["report"] == {
        "status": "error", "error": "Usage credential or HTTPS client is unavailable.",
    }
    assert env_name not in json.dumps(failed)
    assert "lastSuccessful" not in failed
    assert structured(*inspect) == failed

    invalid_account = "Invalid usage account configuration"
    for native, message in [
        ({"tokenEnv": "CODEX_ACCESS_TOKEN"}, invalid_account),
        ({"tokenEnv": env_name, "meter": "key"}, invalid_account),
        ({"tokenEnv": env_name, "url": "http://127.0.0.1"}, "Invalid usage configuration JSON"),
    ]:
        account["native"] = native
        write_config()
        assert message in error(*inspect, "--refresh")["message"]

    config["accounts"].pop()
    write_config()


def exercise(binary, root):
    home = root / "home"
    home.mkdir(mode=0o700)
    cwd = root / "workspace"
    cwd.mkdir()
    provider = root / "fixture-pi.py"
    provider.write_text(PI_FIXTURE, encoding="utf-8")
    env = {
        "PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
    }
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"pi": {"command": sys.executable, "args": [str(provider)], "probe": False}},
    }), encoding="utf-8")

    def call(*args, child_env=None, code=0):
        result = subprocess.run([binary, "--home", home, *args], cwd=cwd,
                                env=env if child_env is None else child_env,
                                capture_output=True, text=True, timeout=60)
        output = result.stdout + result.stderr
        assert result.returncode == code, (args, output)
        assert PRIVATE not in output, (args, output)
        if code:
            assert not result.stdout, (args, output)
            return result.stderr
        assert not result.stderr, (args, output)
        return result.stdout

    def structured(*args, **kwargs):
        return json.loads(call(*args, "--json", **kwargs))

    def error(*args, **kwargs):
        return structured(*args, code=1, **kwargs)["error"]

    # A conventional provider variable and login file never supply a usage credential.
    env["CODEX_ACCESS_TOKEN"] = PRIVATE
    codex_home = root / ".codex"
    codex_home.mkdir(mode=0o700)
    (codex_home / "auth.json").write_text(json.dumps({"tokens": {"access_token": PRIVATE}}),
                                         encoding="utf-8")

    with FixtureHost(binary, home, env) as daemon:
        daemon.start()
        assert structured("usage") == structured("usage", "ls") == []
        assert call("usage", "ls").strip() == "No usage reports returned"
        assert call("usage", "-q") == ""
        assert structured("provider", "usage") == {"reports": []}

        agent = structured("run", "--provider", "pi", "--no-wait", "fixture")["id"]
        source = home / "data/usage-sources.json"
        source.write_text(json.dumps({"version": 1, "accounts": [
            {"source": "codex", "key": "work.account", "label": "Work", "planLabel": "Pro",
             "fixture": {"email": PRIVATE, "rate_limit": {"primary_window": {
                 "used_percent": 22.5, "limit_window_seconds": 18000, "reset_at": 1791565200}}}},
            {"source": "claude", "key": "first", "manual": True,
             "fixture": {"five_hour": {"utilization": 44}}},
            {"source": "claude", "key": "second", "manual": True,
             "fixture": {"five_hour": {"utilization": 55}}},
            {"source": "openrouter-host", "key": "credits",
             "fixture": {"data": {"total_credits": 2.5, "total_usage": 0}}},
            {"source": "zai", "key": "unavailable", "fixture": {}},
            {"source": "codex", "key": "work.account", "agentId": agent, "provider": "pi",
             "fixture": {"rate_limit": {"primary_window": {"used_percent": 91}}}},
        ]}), encoding="utf-8")

        # Inspect must work on the first request after the account file appears.
        cold = structured("usage", "inspect", "codex:work.account")
        assert cold["report"]["windows"][0]["usedPct"] == 22.5
        listed = structured("usage")
        assert listed == structured("usage", "ls") == json.loads(call("usage", "ls", "-o", "json"))
        assert {row["id"] for row in listed} == {
            "codex:work.account", "claude:first", "claude:second", "openrouter-host:credits",
            "zai:unavailable",
        }
        assert cold == next(row for row in listed if row["id"] == cold["id"])
        assert structured("provider", "usage", "--report", cold["id"]) == {"reports": [cold]}
        for args in [("usage", "ls", "--agent", agent), ("usage", "--agent", agent, "ls"),
                     ("usage", "--agent", agent)]:
            scoped = structured(*args)
            assert len(scoped) == 1 and scoped[0]["id"] == cold["id"]
            assert scoped[0]["report"]["windows"][0]["usedPct"] == 91
        assert "Unknown agent" in error("usage", "ls", "--agent", "unknown-agent")["message"]

        summary = call("usage", "ls", "--no-color")
        for text in ("REPORT ID", "SOURCE", "ACCOUNT", "STATUS", "FETCHED (LATEST ATTEMPT)",
                     "22.5% used", "2.5 remaining", "Not fetched yet", "No usage or quota"):
            assert text in summary, (text, summary)
        assert "REPORT ID" not in call("usage", "--no-headers", "ls")
        assert call("usage", "ls", "--quiet", "--json").splitlines() == [r["id"] for r in listed]
        assert call("usage", "inspect", cold["id"], "-q").strip() == cold["id"]
        detail = call("usage", "inspect", cold["id"])
        for text in ("Plan: Pro", "Latest attempt:", "Last successful:", "Resets:", "Balances:"):
            assert text in detail, (text, detail)

        first = structured("usage", "inspect", "claude:first", "--refresh")
        assert first["report"]["windows"][0]["usedPct"] == 44
        second = structured("usage", "inspect", "claude:second")
        assert second["report"]["status"] == "not_fetched"
        all_refreshed = structured("usage", "ls", "--refresh")
        assert next(r for r in all_refreshed if r["id"] == second["id"])["report"]["windows"][0]["usedPct"] == 55
        assert error("usage", "inspect", "codex:work")["code"] == "REPORT_NOT_FOUND"

        exercise_native_codex(home, structured, error)
        exercise_export_accounts(home, structured, error, call)

    fake_ssh = root / "fixture-ssh"
    fake_ssh.write_text(f"#!{sys.executable}\n{SSH_PEER}", encoding="utf-8")
    fake_ssh.chmod(0o700)
    log = root / "queries.jsonl"
    remote = ("--host", "ssh://fixture-usage")
    peer_env = {
        **env, "PILSNER_SSH_EXECUTABLE": str(fake_ssh), "USAGE_QUERY_LOG": str(log),
        "USAGE_FIXTURE_REPORT": json.dumps(FIXTURE_REPORT),
    }

    def peer(*args, mode="supported", **kwargs):
        return call(*remote, *args, child_env={**peer_env, "USAGE_FIXTURE_MODE": mode}, **kwargs)

    def queries():
        if not log.exists():
            return []
        records = [json.loads(line) for line in log.read_text().splitlines()]
        log.unlink()
        return records

    for args in [("usage", "--agent", "some-agent", "inspect", REPORT_ID),
                 ("usage", "inspect", REPORT_ID, "--agent", "some-agent")]:
        conflict = json.loads(peer(*args, "--json", mode="older", code=1))["error"]
        assert conflict["code"] == "INVALID_OPTIONS"
    older = json.loads(peer("usage", "--json", mode="older", code=1))["error"]
    assert older["code"] == "UNSUPPORTED_HOST" and not queries()
    denied = json.loads(peer("usage", "--json", mode="denied", code=1))["error"]
    assert "not authorized" in denied["message"] and queries() == [{}]

    assert json.loads(peer("usage", "inspect", REPORT_ID, "--refresh", "--json", mode="target-only")) == FIXTURE_REPORT
    assert queries() == [{}, {"reportIds": [REPORT_ID], "forceRefresh": True}]
    assert json.loads(peer("usage", "ls", "--agent", "agt_exact", "--refresh", "--json")) == [FIXTURE_REPORT]
    assert queries() == [{"agentId": "agt_exact", "forceRefresh": True}]
    retained = peer("usage", "inspect", REPORT_ID)
    assert queries() == [{}]
    for text in ("Latest attempt: 2026-10-09T12:06:00Z", "Last successful: 2026-10-09T12:00:00Z",
                 "Rate limited Retrying at", "Retained usage:", "Weekly: - used, 0% remaining",
                 "Runs out: 2026-10-09T16:00:00Z", "Shortfall: 4.25%", "Credit: 0 used",
                 "Tier: Fixture tier", "Login rejected (HTTP 401). Run fixture login"):
        assert text in retained, (text, retained)
    print("PASS: usage defaults, exact inspect, scoped accounts, native and export refresh, output, and capability checks")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-usage-cli-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
