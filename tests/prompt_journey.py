#!/usr/bin/env python3
"""Exercise CLI prompt input, private Codex images, and wait results on loopback."""
import base64
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from cli_deadlines import cli_timeout


PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC"
)
THREAD = "cli-prompt-fixture-thread"


def eventually(read, label):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        if value := read():
            return value
        time.sleep(.025)
    raise AssertionError(label)


def exercise(binary, root):
    home, cwd = root / "home", root / "project"
    home.mkdir(mode=0o700)
    cwd.mkdir(mode=0o700)
    image = root / "image.png"
    image.write_bytes(PNG)
    invalid = root / "broken.png"
    invalid.write_bytes(b"this is not a PNG")
    prompt_file = root / "prompt.txt"
    file_text = "  File caf\u00e9 \U0001f331\r\n\tline two  \n"
    stdin_text = "\tstdin \u96ea \U0001f30d\r\n\nlast line  "
    prompt_file.write_bytes(file_text.encode())
    journal = root / "native.jsonl"
    endpoint = home / "runtime/endpoint.json"
    fixture = Path(__file__).resolve().with_name("prompt_provider.py")
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True} for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {"command": sys.executable, "args": ["-B", str(fixture), str(root)], "probe": False},
        },
    }))
    env = {"HOME": str(home), "PATH": os.defpath, "TMPDIR": tempfile.gettempdir()}

    def run(*args, data=None, fail=False):
        request = subprocess.run(
            [binary, "--home", home, "--json", *args],
            input=data, env=env, capture_output=True, timeout=cli_timeout(args, 20),
        )
        if fail:
            assert request.returncode != 0, args
            return request.stderr.decode()
        assert request.returncode == 0, (args, request.stderr.decode())
        return json.loads(request.stdout)

    def turns():
        return [json.loads(line) for line in journal.read_text().splitlines()] if journal.exists() else []

    seen = []

    def check_turn(prompt, images=0):
        rows = turns()
        assert len(rows) == len(seen) + 1, rows
        latest = rows[-1]
        assert latest["prompt"] == prompt, latest
        assert len(latest["images"]) == images, latest
        for path in latest["images"]:
            eventually(lambda: not Path(path).exists(), "Native image was not removed after the turn")
        seen.append(latest)

    def idle(identifier, agent_id, expected="Fixture completed"):
        result = run("wait", identifier)
        assert result["id"] == agent_id and result["status"] == "idle", result
        assert result["sessionId"] == THREAD, result
        assert result["lastMessage"] == expected, result

    run("daemon", "start")
    try:
        info = json.loads(endpoint.read_text())
        assert info["listen"].startswith("127.0.0.1:")
        workspace_id = run("workspace", "create", cwd)["id"]
        new = ("run", "--workspace", workspace_id)
        for args in [
            (*new, "--image", invalid, "must not launch"),
            (*new, "--prompt-file", prompt_file, "--prompt", "conflict"),
            (*new, "--prompt-file", prompt_file, "positional conflict"),
            (*new, "--prompt", "named", "positional conflict"),
        ]:
            assert run(*args, fail=True)
            assert run("agent", "list") == []
            assert not journal.exists(), "Invalid input started a provider"

        title = "CLI prompt fixture"
        created = run(*new, "--title", title, "--image", image, "--prompt", "Inspect the fixture PNG")
        agent_id = created["id"]
        idle(title, agent_id)
        idle(agent_id[:16], agent_id)
        check_turn("Inspect the fixture PNG", images=1)

        run("agent", "send", agent_id, "--image", image)
        idle(agent_id, agent_id)
        check_turn("", images=1)

        run("send", agent_id, "--prompt-file", prompt_file)
        idle(agent_id, agent_id)
        check_turn(file_text)

        run("agent", "send", agent_id, "--prompt-file", "-", data=stdin_text.encode())
        idle(agent_id, agent_id)
        check_turn(stdin_text)

        run("agent", "send", agent_id, "--prompt", "Named follow-up", "--behavior", "queue")
        idle(agent_id, agent_id)
        check_turn("Named follow-up")

        assert run("send", agent_id, "--prompt-file", "-", "--prompt", "conflict",
                   data=b"stdin", fail=True)
        assert run("agent", "send", agent_id, "--image", invalid, "invalid follow-up", fail=True)
        assert turns() == seen

        run("send", agent_id, "Plain follow-up")
        idle(agent_id, agent_id)
        check_turn("Plain follow-up")

        run("send", agent_id, "Hold for CLI timeout")
        eventually(lambda: any(row["data"].get("text") == "Fixture is holding"
                               for row in run("logs", agent_id)), "Held turn never started")
        timeout = run("wait", agent_id, "--timeout", "1")
        assert timeout["id"] == agent_id and timeout["status"] == "timeout", timeout
        assert timeout["lastMessage"] is None
        assert run("agent", "inspect", agent_id)["status"] == "running"
        run("agent", "stop", agent_id)
        stopped = run("agent", "wait", agent_id)
        assert stopped["id"] == agent_id and stopped["status"] == "idle", stopped
        assert stopped["sessionId"] == THREAD, stopped
        check_turn("Hold for CLI timeout")

        run("send", agent_id, "Ask for fixture permission")
        waiting = run("wait", agent_id, "--timeout", "5s")
        assert waiting["id"] == agent_id and waiting["status"] == "permission", waiting
        pending = run("permission", "list", agent_id)
        assert len(pending) == 1
        assert waiting["pendingPermissions"][0]["id"] == pending[0]["id"]
        assert run("permission", "resolve", agent_id, pending[0]["id"], "deny")["resolved"]
        idle(agent_id, agent_id, expected="Fixture permission denied")
        check_turn("Ask for fixture permission")
        assert run("permission", "list", agent_id) == []
        print("PASS: CLI prompt sources, private image lifetime, timeout, permissions and durable wait output.")
    finally:
        run("daemon", "stop")
        eventually(lambda: not endpoint.exists(), "Fixture daemon did not stop")


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 2 or not Path(sys.argv[1]).is_absolute():
        raise SystemExit("usage: python3 -B tests/prompt_journey.py /absolute/path/to/pilsner (assertions enabled)")
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-prompt-cli-") as temp:
        exercise(Path(sys.argv[1]).resolve(), Path(temp).resolve())
