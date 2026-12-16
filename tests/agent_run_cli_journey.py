#!/usr/bin/env python3
"""Exercise formatted, raw, and scoped agent runs against a disposable daemon."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost
from prompt_journey import PNG

MODEL = "fixture-model"
HOLD = "Hold for CLI timeout"


def exercise(binary, root):
    home, checkout, away = (root / name for name in ("home", "checkout", "away"))
    for path in (home, checkout, away):
        path.mkdir(mode=0o700)
    (root / "image.png").write_bytes(PNG)
    fixture = Path(__file__).resolve().with_name("prompt_provider.py")
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": sys.executable, "probe": False,
                      "args": ["-B", str(fixture), str(root)],
                      "models": [{"id": "fixture-default"}, {"id": MODEL}],
                      "defaultModel": "fixture-default"},
            **{name: {"disabled": True}
               for name in ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }), encoding="utf-8")
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}
    journal = root / "native.jsonl"

    def call(*args, scope=None, fail=False):
        reply = subprocess.run([binary, "--home", home, *args], cwd=away,
                               env={**env, **(scope or {})}, text=True,
                               capture_output=True, timeout=30)
        if fail:
            assert reply.returncode != 0 and not reply.stdout.strip() and reply.stderr, (args, reply)
            return reply.stderr
        assert reply.returncode == 0 and not reply.stderr, (args, reply)
        return reply.stdout

    def raw(*args, **options):
        return json.loads(call("--json", *args, **options))

    def formatted(*args, **options):
        return json.loads(call("--format", "json", *args, **options))

    def get(ident):
        return raw("rpc", "agent.get", json.dumps({"id": ident}))

    def prompts():
        if not journal.exists():
            return []
        return [json.loads(line)["prompt"] for line in journal.read_text().splitlines()]

    def wait_for_prompt(expected):
        deadline = time.monotonic() + 15
        while expected not in prompts():
            assert time.monotonic() < deadline, (expected, prompts())
            time.sleep(0.025)

    def result(receipt, *, title, status):
        ident = receipt["agentId"]
        assert ident.startswith("agt_"), receipt
        assert receipt == {"agentId": ident, "status": status, "provider": "codex",
                           "cwd": str(checkout), "title": title}, receipt
        return ident

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        workspace = raw("workspace", "create", checkout)["id"]
        outside = raw("workspace", "create", away)["id"]
        caller = raw("rpc", "agent.create", json.dumps({
            "workspaceId": workspace, "provider": "codex", "title": "Run caller",
        }))["id"]
        scope = {"PILSNER_AGENT_ID": caller, "PILSNER_WORKSPACE_ID": workspace,
                 "PILSNER_AGENT_SERVER_ID": endpoint["serverId"]}
        initial = raw("agent", "list")
        for args, inherited in [
            (("--workspace", workspace, "--provider", f"codex/{MODEL}", "--model", "other"), None),
            (("--workspace", workspace, "--label", "Paseo.parent-agent-id=spoofed"), None),
            (("--workspace", outside), scope),
            (("--cwd", checkout), scope),
            ((), {**scope, "PILSNER_AGENT_SERVER_ID": "wrong-host"}),
            ((), {**scope, "PILSNER_WORKSPACE_ID": outside}),
        ]:
            call("--format", "json", "run", *args, "Must never launch", scope=inherited, fail=True)
            assert raw("agent", "list") == initial
            assert not prompts()

        named = (("--workspace", workspace, "--provider", f"codex/{MODEL}",
                  "--name", "Named run", "--label", "team=ops", "--label", "region=us"))
        completed = result(formatted("run", *named, "Run in foreground"),
                           title="Named run", status="completed")
        saved = get(completed)
        assert saved["model"] == MODEL and saved["title"] == "Named run", saved
        assert saved["labels"] == {"team": "ops", "region": "us"}, saved

        scoped = result(formatted("agent", "run", "--name", "Scoped child", "From caller",
                                  scope=scope), title="Scoped child", status="completed")
        child = get(scoped)
        assert child["workspaceId"] == workspace and child["parentId"] == caller, child

        legacy = raw("run", "--workspace", workspace, "--title", "Raw run", "Raw receipt")
        assert legacy["id"].startswith("agt_") and "agentId" not in legacy, legacy
        quiet = call("-q", "agent", "run", "--workspace", workspace, "Quiet receipt").strip()
        assert quiet.startswith("agt_") and get(quiet)["workspaceId"] == workspace

        detached = formatted("agent", "run", "--workspace", workspace, "--name", "Detached",
                             "--no-wait", HOLD)
        assert detached["status"] in ("created", "running"), detached
        running = result(detached, title="Detached", status=detached["status"])
        wait_for_prompt(HOLD)
        assert get(running)["status"] == "running"
        raw("agent", "stop", running)

        timed = result(formatted("run", "--workspace", workspace, "--name", "Timed",
                                 "--wait-timeout", "1s", HOLD), title="Timed", status="timeout")
        assert get(timed)["status"] == "running"
        assert prompts().count(HOLD) == 2
        raw("agent", "stop", timed)

        args = ("--key", "run-fixture-receipt", "run", "--workspace", workspace,
                "--name", "Keyed run", "Keyed prompt")
        keyed = result(formatted(*args), title="Keyed run", status="completed")
        assert result(formatted(*args), title="Keyed run", status="completed") == keyed
        assert prompts() == ["Run in foreground", "From caller", "Raw receipt", "Quiet receipt",
                             HOLD, HOLD, "Keyed prompt"], prompts()
        for flag in ("--background", "-d", "--detach", "--hidden"):
            receipt = formatted("run", "--cwd", checkout, flag, "--title", flag[1:].strip("-"), HOLD)
            assert receipt["status"] in ("created", "running"), receipt
            saved = get(receipt["agentId"])
            assert saved["background"] == (flag == "--hidden"), saved
            raw("agent", "stop", receipt["agentId"])
        print("PASS: run receipts, model, labels, scope, timeout, quiet output, and keyed replay")


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-agent-run-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
