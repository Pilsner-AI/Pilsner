#!/usr/bin/env python3
"""Exercise OpenCode variant discovery and turn submission through the real host and CLI."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost


SESSION = "fixture-opencode-session"
PROVIDER = r"""
import json
import os
from pathlib import Path
import sys

base, *args = sys.argv[1:]
assert base == "fixture-base"
assert Path.cwd() == Path(os.environ["FIXTURE_WORKSPACE"])
with Path(os.environ["FIXTURE_CALLS"]).open("a") as out:
    print(json.dumps(args), file=out)
if args == ["--version"]:
    print("1.19.6")
    sys.exit(0)
if args == ["fixture-inventory", "models", "--verbose"]:
    assert os.environ["PWD"] == os.getcwd()
    if os.environ.get("PILSNER_SLOW_OPENCODE_PROBE") == "1":
        import time
        time.sleep(3)
    for model, variants in (
        ("first", {"default": {}, "deep": {}}),
        ("second", {"other-only": {}}),
        ("plain", {}),
    ):
        print(f"fixture/{model}")
        print(json.dumps({"providerID": "fixture", "id": model, "variants": variants}, indent=2))
    sys.exit(0)

assert args[:5] == ["--agent", "build", "run", "--format", "json"]
prompt = args[-1]
assert args[-2] == "--"
session = "fixture-opencode-session"
print(json.dumps({"type": "text", "sessionID": session, "part": {"text": "Reply: " + prompt}}))
print(json.dumps({"type": "step_finish", "sessionID": session}))
"""


def exercise(binary, root):
    home, workspace = root / "home", root / "workspace"
    home.mkdir(mode=0o700)
    workspace.mkdir(mode=0o700)
    provider, calls = root / "fake_opencode.py", root / "opencode.jsonl"
    provider.write_text(PROVIDER, encoding="utf-8")
    settings = {name: {"disabled": True}
                for name in ("claude", "codex", "copilot", "pi", "omp")}
    settings["opencode"] = {
        "command": sys.executable,
        "args": ["-B", str(provider), "fixture-base"],
        "probeArgs": ["fixture-inventory"],
        "probe": True,
        "defaultModeId": "build",
        "env": {"FIXTURE_CALLS": str(calls), "FIXTURE_WORKSPACE": str(workspace)},
    }
    if os.environ.get("PILSNER_SLOW_OPENCODE_PROBE") == "1":
        settings["opencode"]["env"]["PILSNER_SLOW_OPENCODE_PROBE"] = "1"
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

    def cli(*args):
        result = subprocess.run(
            [binary, "--home", home, "--json", *args], env=env, cwd=root,
            capture_output=True, text=True, timeout=60,
        )
        assert result.returncode == 0, (args, result.stdout, result.stderr)
        return json.loads(result.stdout)

    def sent(aid, prompt):
        cli("send", aid, prompt)
        state = cli("wait", aid, "--timeout", "30s")
        assert state["status"] == "idle" and state["sessionId"] == SESSION, state

    def invocations():
        return [json.loads(line) for line in calls.read_text(encoding="utf-8").splitlines()]

    inventory = ["fixture-inventory", "models", "--verbose"]
    run = ["--agent", "build", "run", "--format", "json", "--dir", str(workspace)]
    resume = ["--session", SESSION]
    first_model = ["--model", "fixture/first"]
    deep = ["--variant=deep"]

    with FixtureHost(binary, home, env) as daemon:
        before = daemon.start()
        wid = cli("workspace", "create", workspace)["id"]
        catalog = cli("provider", "refresh", "--workspace", wid, "opencode")
        assert catalog["cwd"] == str(workspace), catalog
        opencode = next(row for row in catalog["providers"] if row["provider"] == "opencode")
        assert opencode["status"] == "ready" and not opencode.get("error"), opencode
        models = {
            row["id"]: ([item["id"] for item in row.get("thinkingOptions", [])],
                        row.get("defaultThinkingOptionId"))
            for row in opencode["models"]
        }
        assert models == {
            "fixture/first": (["default", "deep"], "default"),
            "fixture/second": (["default", "other-only"], "default"),
            "fixture/plain": ([], None),
        }, models
        assert invocations() == [inventory]

        blank = subprocess.run(
            [binary, "--home", home, "--json", "run", "--workspace", wid, "--provider",
             "opencode", "--model", "fixture/first", "--thinking", "  ", "empty option"],
            env=env, cwd=root, capture_output=True, text=True, timeout=60,
        )
        assert blank.returncode != 0 and "--thinking cannot be empty" in blank.stderr, blank
        assert invocations() == [inventory]
        agent = cli("run", "--workspace", wid, "--provider", "opencode",
                    "--model", "fixture/first", "--thinking", " deep ", "first turn")
        assert agent["status"] == "idle" and agent["sessionId"] == SESSION, agent
        assert agent["thinkingOptionId"] == "deep", agent
        aid = agent["id"]
        after = daemon.restart()
        assert after["serverId"] == before["serverId"], (before, after)
        persisted = cli("agent", "inspect", aid)
        assert persisted["thinkingOptionId"] == "deep" and persisted["sessionId"] == SESSION, persisted
        sent(aid, "resumed turn")

        default = cli("agent", "configure", aid, "--thinking", "default")
        assert default["thinkingOptionId"] == "default", default
        sent(aid, "default turn")
        cleared = cli("rpc", "agent.configure", json.dumps({
            "agentId": aid, "config": {"thinkingOptionId": None},
        }))
        assert cleared.get("thinkingOptionId") is None, cleared
        sent(aid, "cleared turn")

        rejected = cli("run", "--no-wait", "--workspace", wid, "--provider", "opencode",
                       "--model", "fixture/first", "--thinking", "other-only", "must not reach CLI")
        error = cli("wait", rejected["id"], "--timeout", "30s")
        assert error["status"] == "error" and error.get("sessionId") is None, error
        failed = [row for row in cli("logs", rejected["id"]) if row["kind"] == "failed"]
        assert len(failed) == 1 and "OpenCode thinking option for this model" in str(failed[0]), failed

        expected = [
            inventory,
            ["--version"],
            inventory,
            run + first_model + deep + ["--", "first turn"],
            ["--version"],
            inventory,
            run + resume + first_model + deep + ["--", "resumed turn"],
            ["--version"],
            run + resume + first_model + ["--", "default turn"],
            ["--version"],
            run + resume + first_model + ["--", "cleared turn"],
            ["--version"],
            inventory,
        ]
        assert invocations() == expected, invocations()
        replies = [row["data"]["text"] for row in cli("logs", aid) if row["kind"] == "text_delta"]
        assert replies == ["Reply: " + prompt for prompt in
                           ("first turn", "resumed turn", "default turn", "cleared turn")], replies
        print("PASS: OpenCode model variants, persisted resume, default and clear, and wrong-model rejection")


if __name__ == "__main__":
    if len(sys.argv) != 2 or not Path(sys.argv[1]).is_absolute():
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-opencode-variant-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
