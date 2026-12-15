#!/usr/bin/env python3
"""A lost fork acknowledgment must survive restart and require explicit review."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from cli_deadlines import cli_timeout

binary = Path(sys.argv[1]).resolve()
fixture = Path(__file__).resolve().with_name("rewind_provider.py")

with tempfile.TemporaryDirectory(prefix="pilsner-rewind-") as work:
    root = Path(work)
    home = root / "host"
    home.mkdir(mode=0o700)
    project = root / "project"
    project.mkdir()
    env = {k: v for k, v in os.environ.items() if k in {"PATH", "SYSTEMROOT", "TMPDIR", "LANG"}}
    env["HOME"] = work
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"codex": {"command": sys.executable, "args": [str(fixture), work]}},
    }))
    (root / "drop-fork-reply").touch()

    def run(*args, error=None):
        p = subprocess.run([binary, "--home", home, "--json", *args], env=env,
                           text=True, capture_output=True, timeout=cli_timeout(args, 30))
        if error is not None:
            assert p.returncode and error in p.stderr, (args, p.stderr, p.stdout)
        else:
            assert p.returncode == 0, (args, p.stderr)
            return json.loads(p.stdout)

    initial = run("daemon", "start")
    try:
        workspace = run("workspace", "create", str(project))["id"]
        agent = run("run", "--workspace", workspace, "first")["id"]
        run("send", agent, "second")
        assert run("wait", agent)["status"] == "idle"
        original = run("logs", agent)
        cut = [e["seq"] for e in original if e["kind"] == "user_message"][-1]
        rewind = ("--key", "ambiguous", "agent", "rewind", "from", agent, str(cut))
        run(*rewind, error="not confirmed")
        status = ("agent", "rewind", "status", agent)
        pending = run(*status)
        assert pending == {"needsReview": True, "requestId": "ambiguous", "retireFromSeq": cut}
        assert run("daemon", "restart")["pid"] != initial["pid"]
        assert run(*status) == pending
        run(*rewind, error="no change repeated")
        run("send", agent, "must never run", error="rewind")
        run("agent", "archive", agent, error="rewind")
        run("workspace", "archive", workspace, error="rewind")
        keep = ("agent", "rewind", "keep-original", agent)
        run(*keep, "wrong", error="wrong rewind")
        assert run("logs", agent) == original
        history = root / "native-history.json"
        saved = json.loads(history.read_text())
        assert saved["fixture-source"] == saved["fixture-rewound"]
        history.write_text(json.dumps({**saved, "fixture-source": saved["fixture-source"][:-1]}))
        run(*keep, "ambiguous", error="turn")
        assert run(*status) == pending
        history.write_text(json.dumps(saved))
        assert run(*keep, "ambiguous")["keptOriginal"]
        assert not run(*status)["needsReview"]
        run(*rewind, error="no change repeated")
        run("send", agent, "after review")
        assert run("wait", agent)["sessionId"] == "fixture-source"
        events = [json.loads(s) for s in (root / "native-events.jsonl").read_text().splitlines()]
        assert sum(e["method"] == "thread/fork" for e in events) == 1
        assert not any(e["method"] == "thread/rollback" for e in events)
        assert [e["prompt"] for e in events if e["method"] == "turn/start"] == [
            "first", "second", "after review"
        ]
        assert json.loads(history.read_text())["fixture-rewound"] == saved["fixture-rewound"]
        print("PASS: one unacknowledged fork, restart, held sends, verified original and safe continuation.")
    finally:
        run("daemon", "stop")
