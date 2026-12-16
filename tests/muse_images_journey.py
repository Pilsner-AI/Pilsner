#!/usr/bin/env python3
"""Exercise Muse image prompts through the real CLI and a loopback host."""
import base64
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost

PEER = Path(__file__).resolve().parents[1] / "crates/providers/tests/muse_image_fixture.py"
PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC"


def exercise(binary, root):
    home, checkout = root / "home", root / "checkout"
    for path in (home, checkout):
        path.mkdir(mode=0o700)
    image = root / "fixture.png"
    image.write_bytes(base64.b64decode(PNG))
    unsupported = root / "fixture.svg"
    unsupported.write_text("<svg />", encoding="utf-8")
    journal = root / "turns"
    settings = home / "config.json"
    settings.write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True}
               for name in ("codex", "claude", "copilot", "omp", "opencode", "pi")},
            "muse": {"command": sys.executable, "args": ["-B", str(PEER), str(journal)], "probe": False},
        },
    }), encoding="utf-8")
    settings.chmod(0o600)
    env = {
        "HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
        "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1", "TOKIO_WORKER_THREADS": "2",
    }

    def cli(*args, fail=False):
        proc = subprocess.run([binary, "--home", home, "--json", *args], cwd=checkout,
                              env=env, capture_output=True, text=True, timeout=60)
        assert (proc.returncode != 0) == fail, (args, proc.stdout, proc.stderr)
        assert PNG not in proc.stdout + proc.stderr
        return proc.stderr if fail else json.loads(proc.stdout)

    with FixtureHost(binary, home, env) as host:
        host.start()
        wid = cli("workspace", "create", checkout)["id"]
        run = ("run", "--workspace", wid, "--provider", "muse")
        assert cli(*run, "--image", unsupported, fail=True)
        assert cli("agent", "list") == [] and not journal.exists()
        agent = cli(*run, "--image", image, "Inspect this image")
        aid = agent["id"]
        assert agent["status"] == "idle" and agent["sessionId"] == "msp-image-fixture"
        cli("send", aid, "--image", image)
        resumed = cli("wait", aid, "--timeout", "30s")
        assert resumed["status"] == "idle" and resumed["sessionId"] == agent["sessionId"]
        history = cli("logs", aid)
        assert [row["data"]["text"] for row in history if row["kind"] == "text_delta"] == [
            "seen:mixed", "seen:image-only",
        ]
        assert "base64Data" not in json.dumps(history)
        assert [json.loads(line) for line in journal.read_text().splitlines()] == [
            {"turn": "mixed", "displayText": "Inspect this image"},
            {"turn": "image-only", "displayText": ""},
        ]
    print("PASS: Muse CLI mixed and image-only prompts, type rejection, and private history")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-muse-images-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
