#!/usr/bin/env python3
"""Check that run environment overrides stay with one agent across restart."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from mcp_fixture import FixtureHost

REGION = "fixture-atlas-region"
FEATURE = "fixture-feature=enabled"
OTHER = "fixture-other-region"
REJECTED = "fixture-rejected-value"
HOLD = "Keep the first run active"
KEYS = ("ATLAS_REGION", "ATLAS_FEATURE", "ATLAS_EMPTY")


def provider(root):
    assert not {"PILSNER_DAEMON_PASSWORD", "PILSNER_PASSWORD", "PASEO_PASSWORD"}.intersection(os.environ)
    agent = os.environ["PILSNER_AGENT_ID"]
    thread = f"env-thread-{agent}"
    active = None

    def emit(**frame):
        print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)

    def event(method, **params):
        emit(method=method, params={"threadId": thread, **params})

    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        params = request.get("params", {})
        if method == "initialized":
            continue
        if method == "initialize":
            emit(id=request["id"], result={"userAgent": "codex/0.159.0"})
        elif method in ("thread/start", "thread/resume"):
            if method == "thread/resume":
                assert params["threadId"] == thread
            emit(id=request["id"], result={"thread": {"id": thread}})
        elif method == "turn/start":
            assert params["threadId"] == thread and active is None, request
            prompt = "".join(part["text"] for part in params["input"] if part["type"] == "text")
            with (root / "native.jsonl").open("a", encoding="utf-8") as journal:
                print(json.dumps({"agent": agent, "prompt": prompt,
                                  "env": {key: os.environ.get(key) for key in KEYS}}), file=journal)
            active = uuid4().hex
            emit(id=request["id"], result={"turn": {"id": active}})
            event("turn/started", turn={"id": active})
            if prompt != HOLD:
                event("item/agentMessage/delta", turnId=active, itemId=f"reply-{active}", delta="Done")
                event("turn/completed", turn={"id": active, "status": "completed"})
                active = None
        elif method == "turn/interrupt":
            assert active == params["turnId"]
            emit(id=request["id"], result={})
            event("turn/completed", turn={"id": active, "status": "interrupted"})
            active = None
        else:
            raise AssertionError(method)


def exercise(binary, root):
    home, checkout = root / "home", root / "checkout"
    for path in (home, checkout):
        path.mkdir(mode=0o700)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            "codex": {"command": sys.executable, "probe": False,
                      "args": ["-B", str(Path(__file__).resolve()), "--provider", str(root)],
                      "env": {"ATLAS_REGION": "configured-region", "ATLAS_EMPTY": "configured-nonempty"}},
            **{name: {"disabled": True}
               for name in ("claude", "copilot", "opencode", "pi", "omp")},
        },
    }), encoding="utf-8")
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "TOKIO_WORKER_THREADS": "2"}

    def call(*args, fail=False, scope=None):
        reply = subprocess.run([binary, "--home", home, *args], cwd=checkout,
                               env={**env, **(scope or {})}, capture_output=True,
                               text=True, timeout=60)
        for value in (REGION, FEATURE, OTHER, REJECTED):
            assert value not in reply.stdout + reply.stderr, (args, reply)
        if fail:
            assert reply.returncode != 0 and not reply.stdout.strip() and reply.stderr, (args, reply)
            return reply.stderr
        assert reply.returncode == 0 and not reply.stderr, (args, reply)
        return json.loads(reply.stdout)

    def raw(*args):
        return call("--json", *args)

    def run(*args, **options):
        return call("--format", "json", *args, **options)

    def journal():
        log = root / "native.jsonl"
        return [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []

    def wait_for_start(ident):
        deadline = time.monotonic() + 15
        while not any(row["agent"] == ident for row in journal()):
            assert time.monotonic() < deadline, (ident, journal())
            time.sleep(0.025)

    def record(ident):
        return raw("rpc", "agent.get", json.dumps({"id": ident}))

    def entry(ident, prompt, region, feature, empty):
        return {"agent": ident, "prompt": prompt,
                "env": dict(zip(KEYS, (region, feature, empty)))}

    launch = {"PILSNER_DAEMON_PASSWORD": uuid4().hex, "PILSNER_PASSWORD": uuid4().hex,
              "PASEO_PASSWORD": uuid4().hex}
    with FixtureHost(binary, home, env | launch) as host:
        endpoint = host.start()
        workspace = raw("workspace", "create", checkout)["id"]
        initial = raw("agent", "list")
        for assignment in ("ATLAS_REGION", f"BAD-NAME={REJECTED}",
                           f"PILSNER_AGENT_ID={REJECTED}", f"PATH={REJECTED}"):
            run("run", "--workspace", workspace, "--env", assignment, "Must not launch", fail=True)
            assert raw("agent", "list") == initial and not journal()

        args = ("--key", "env-fixture", "run", "--workspace", workspace, "--no-wait")
        overrides = ("--env", f"ATLAS_REGION={REGION}", "--env", f"ATLAS_FEATURE={FEATURE}",
                     "--env", "ATLAS_EMPTY=")
        first = run(*args, *overrides, HOLD)
        agent = first["agentId"]
        assert first["status"] in ("created", "running"), first
        wait_for_start(agent)
        assert record(agent)["status"] == "running"
        first_row = entry(agent, HOLD, REGION, FEATURE, "")
        assert journal() == [first_row]

        scope = {"PILSNER_AGENT_ID": agent, "PILSNER_WORKSPACE_ID": workspace,
                 "PILSNER_AGENT_SERVER_ID": endpoint["serverId"]}
        prior = raw("agent", "list")
        for inherited in (scope, {"PILSNER_WORKSPACE_ID": workspace}):
            run("agent", "run", "--env", f"ATLAS_REGION={REJECTED}", "Must not launch nested",
                scope=inherited, fail=True)
            assert raw("agent", "list") == prior and journal() == [first_row]

        assert run(*args, *overrides, HOLD)["agentId"] == agent
        run(*args, "--env", f"ATLAS_REGION={REJECTED}", *overrides[2:], HOLD, fail=True)
        assert raw("agent", "list") == prior and journal() == [first_row]

        plain = run("run", "--workspace", workspace, "Run with the configured defaults")
        assert plain["status"] == "completed" and plain["agentId"] != agent
        unrelated = plain["agentId"]
        second_row = entry(unrelated, "Run with the configured defaults",
                           "configured-region", None, "configured-nonempty")
        assert journal() == [first_row, second_row]
        raw("agent", "stop", agent)
        assert raw("wait", agent)["status"] == "idle"

        host.restart()
        assert run(*args, *overrides, HOLD)["agentId"] == agent
        assert journal() == [first_row, second_row]
        raw("send", agent, "Continue the original agent")
        assert raw("wait", agent)["sessionId"] == f"env-thread-{agent}"
        third_row = entry(agent, "Continue the original agent", REGION, FEATURE, "")

        separate = raw("run", "--workspace", workspace, "--env", f"ATLAS_REGION={OTHER}",
                       "Run with a different override")
        fourth_row = entry(separate["id"], "Run with a different override",
                           OTHER, None, "configured-nonempty")
        assert journal() == [first_row, second_row, third_row, fourth_row]
        for ident in (agent, unrelated, separate["id"]):
            record(ident)
            raw("agent", "inspect", ident)
            raw("logs", ident)
        raw("agent", "list")
    print("PASS: scoped environment overrides, restart continuation, safe projections, and keyed replay")


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--provider":
        assert sys.argv[3] == "app-server"
        provider(Path(sys.argv[2]))
    elif __debug__ and len(sys.argv) == 2:
        with tempfile.TemporaryDirectory(prefix="pilsner-agent-run-env-") as directory:
            exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
    else:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
