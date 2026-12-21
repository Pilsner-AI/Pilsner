#!/usr/bin/env python3
"""Verify the local editor bridge with a synthetic editor and disposable host."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from uuid import uuid4

from daemon_password_journey import PasswordWire
from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire
from service_journey import eventually

LIST = "list_available_editors"
OPEN = "open_in_editor"


def exercise(binary, root, sdk):
    home, checkout, neighbor = (root / name for name in ("home", "editor checkout", "neighbor"))
    for directory in (home, checkout, neighbor):
        directory.mkdir()
    marker, editor = (root / name for name in ("fixture-argv", "synthetic-editor"))
    editor.write_text("""#!/usr/bin/python3
import json, os, pathlib, sys
root = pathlib.Path(__file__).parent
assert "EDITOR_FORBIDDEN_ENV" not in os.environ
with (root / "fixture-argv").open("a") as output:
    print(json.dumps({"args": sys.argv[1:], "cwd": os.getcwd()}), file=output)
""")
    editor.chmod(0o700)
    private = root / "private"
    private.write_text("Private fixture text")
    (checkout / "link").symlink_to(private)
    (checkout / "in-tree-link").symlink_to("valid.txt")
    (checkout / "valid.txt").write_text("Fixture target")
    (checkout / "-switch.txt").write_text("Fixture target with literal prefix")
    os.mkfifo(checkout / "fifo")
    nested = checkout / "nested"
    nested.mkdir()
    (nested / "child.txt").write_text("Separately registered")
    (neighbor / "other.txt").write_text("Untrusted")
    config_path = home / "config.json"
    password = "editor-fixture-" + uuid4().hex
    password_file = home / "fixture-password"
    password_file.write_text(password)
    config = {
        "listen": "127.0.0.1:0", "passwordFile": str(password_file),
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }
    config_path.write_text(json.dumps(config))
    env = {"PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "PILSNER_VSCODE_EXECUTABLE": str(editor), "EDITOR_FORBIDDEN_ENV": "private-fixture-env"}

    def cli(*args):
        result = subprocess.run([binary, "--home", home, "--json", *args], env=env, cwd=root,
                                capture_output=True, text=True, timeout=30, check=True)
        return json.loads(result.stdout)

    def request(wire, method, **fields):
        request_id = str(uuid4())
        wire.send(method + "_request", requestId=request_id, **fields)
        reply = wire.receive(method + "_response", request_id, timeout=10)
        assert reply["requestId"] == request_id
        encoded = json.dumps(reply)
        for private_value in (str(root), password, "private-fixture-env"):
            assert private_value not in encoded, "Editor reply exposed private configuration"
        return reply

    def open_file(wire, **changes):
        defaults = {"cwd": str(checkout), "path": "valid.txt", "editorId": "vscode"}
        return request(wire, OPEN, **(defaults | changes))

    def records():
        return [json.loads(line) for line in marker.read_text().splitlines()] if marker.exists() else []

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        listen = endpoint["listen"]
        token = (home / "runtime/local-credential").read_text().strip()
        primary = cli("workspace", "create", checkout)["id"]
        cli("workspace", "create", neighbor)
        cli("workspace", "create", nested)
        (checkout / ".git").mkdir()
        (checkout / ".git/config").write_text("Reserved")
        with Wire(listen, token, str(uuid4())) as owner, PasswordWire(listen, password) as visitor:
            assert request(owner, LIST)["editors"] == [{"id": "vscode", "label": "Visual Studio Code"}]
            assert open_file(owner)["error"], "Untrusted workspace launched an editor"
            config["trustedWorkspaces"] = [primary]
            config_path.write_text(json.dumps(config))
            assert cli("daemon", "reload")["reloaded"]
            denied = request(visitor, LIST)
            assert denied["editors"] == [] and denied["error"]
            assert open_file(visitor)["error"]
            for changes in (
                {"editorId": "command"}, {"editorId": str(editor)}, {"mode": "reveal"},
                {"cwd": str(root)}, {"cwd": str(neighbor), "path": "other.txt"},
                {"cwd": str(checkout / "nested")}, {"path": str(private)}, {"path": "../private"},
                {"path": "link"}, {"path": "in-tree-link"}, {"path": ".git/config"},
                {"path": "nested/child.txt"}, {"path": "fifo"}, {"path": "."}, {"path": "missing"},
            ):
                assert open_file(owner, **changes)["error"], "Unsafe editor request succeeded"
            assert records() == []
            editor.chmod(0o777)
            assert request(owner, LIST)["editors"] == []
            assert open_file(owner)["error"]
            editor.chmod(0o700)
            for path in ("valid.txt", str(checkout / "-switch.txt")):
                assert open_file(owner, path=path)["error"] is None
            ticket = cli("rpc", "desktop.ticket", "{}")["ticket"]
            with Wire(listen, ticket, str(uuid4())) as desktop:
                assert request(desktop, LIST)["editors"] == [{"id": "vscode", "label": "Visual Studio Code"}]
                assert open_file(desktop)["error"] is None
            actual = eventually("synthetic editor launches", records, lambda rows: len(rows) >= 3)
            expected = [{"args": ["--reuse-window", "--", str(checkout / filename)],
                         "cwd": str(checkout)} for filename in ("valid.txt", "-switch.txt", "valid.txt")]
            assert sorted(actual, key=lambda row: row["args"]) == sorted(expected, key=lambda row: row["args"])
            if sdk:
                node = shutil.which("node")
                assert node
                subprocess.run([node, Path(__file__).with_name("editor_bridge_codec.mjs"), *sdk,
                                listen, checkout], check=True, timeout=180,
                               env={**env, "EDITOR_FIXTURE_CREDENTIAL": token})
                updated = eventually("pinned SDK launches", records, lambda rows: len(rows) >= 5)
                assert updated == [*actual, expected[0], expected[0]]
            config["trustedWorkspaces"] = []
            config_path.write_text(json.dumps(config))
            assert cli("daemon", "reload")["reloaded"]
            assert open_file(owner)["error"], "Trust revocation failed on an existing socket"
            assert len(records()) == (5 if sdk else 3)
    print("PASS: editor scope, trust revocation, exact launch argv, and read admission")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-editor-bridge-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(), args.sdk)
