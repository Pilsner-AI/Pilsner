#!/usr/bin/env python3
"""Exercise local onboarding with disposable homes and loopback sockets."""
import fcntl
import json
import os
from pathlib import Path
import socket
import stat
import subprocess
import sys
import tempfile


PRIVATE = "synthetic-onboard-secret"


def exercise(binary, root):
    home = root / "fresh home"
    config = home / "config.json"
    bin_dir = root / "bin"
    bin_dir.mkdir()
    marker = root / "unexpected commands"
    for name in ("codex", "claude", "opencode", "systemctl", "launchctl", "curl"):
        command = bin_dir / name
        command.write_text('#!/bin/sh\necho "$0" >> "$ONBOARD_MARKER"\nexit 97\n')
        command.chmod(0o700)
    env = {
        "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
        "PATH": f"{bin_dir}:{os.defpath}", "TOKIO_WORKER_THREADS": "2",
        "ONBOARD_MARKER": str(marker), "PILSNER_PASSWORD": PRIVATE,
    }

    def call(*args, selected=home, extra=None, fail=None):
        selection = [] if selected is None else ["--home", selected]
        result = subprocess.run(
            [binary, *selection, *args], env={**env, **(extra or {})}, cwd=root,
            text=True, capture_output=True, timeout=45, stdin=subprocess.DEVNULL,
        )
        assert PRIVATE not in result.stdout + result.stderr, result
        if fail is not None:
            assert result.returncode == 1 and not result.stdout, result
            assert json.loads(result.stderr)["error"]["code"] == fail, result
        else:
            assert result.returncode == 0 and not result.stderr, result
        return result.stdout

    def onboard(*args, **options):
        reply = call("--json", "onboard", *args, **options)
        return json.loads(reply) if reply else None

    def stop(selected):
        call("--json", "daemon", "stop", selected=selected)

    blocked = root / "blocked"
    for variables in (
        {"PILSNER_AGENT_ID": PRIVATE},
        {"PILSNER_WORKSPACE_ID": PRIVATE},
        {"PILSNER_AGENT_SERVER_ID": PRIVATE},
        {"PILSNER_AGENT_ID": ""},
    ):
        onboard(selected=blocked, extra=variables, fail="ONBOARD_SCOPE")
    onboard(
        selected=blocked, extra={"PILSNER_HOST": f"ssh://{PRIVATE}"},
        fail="ONBOARD_LOCAL_ONLY",
    )
    call("--json", "--host", f"ws://{PRIVATE}", "onboard", selected=blocked,
         fail="ONBOARD_LOCAL_ONLY")
    call("--json", "--key", PRIVATE, "onboard", selected=blocked, fail="ONBOARD_KEY")
    onboard("--listen", "127.0.0.1:0", "--port", "0", selected=blocked,
            fail="ONBOARD_LISTENER_CONFLICT")
    for flag, value in (
        ("--listen", "0.0.0.0:0"), ("--listen", "192.0.2.20:7878"),
        ("--listen", "localhost:0"), ("--listen", str(root / "unused.sock")),
        ("--listen", "::"), ("--port", "65536"), ("--port", "+1"),
        ("--port", PRIVATE),
    ):
        onboard(flag, value, selected=blocked, fail="ONBOARD_LOOPBACK_REQUIRED")
    paseo_home = root / ".paseo"
    onboard("--port", "0", selected=paseo_home, fail="DAEMON_HOME_UNSAFE")
    assert not paseo_home.exists()
    assert not blocked.exists()

    # The two products can coexist in one shell. A legacy endpoint, profile or
    # password must never silently select a destination or authenticate a request.
    isolated = root / ".pilsner"
    fixed_credential = "a" * 64
    with socket.create_server(("127.0.0.1", 0)) as sink:
        target = f"127.0.0.1:{sink.getsockname()[1]}"
        ambient = {
            "PASEO_HOME": str(paseo_home), "PASEO_HOST": target,
            "PASEO_PASSWORD": PRIVATE, "PASEO_LISTEN": target,
            "PILSNER_E2E_BINARY": str(binary),
            "PILSNER_E2E_LOCAL_CREDENTIAL": fixed_credential,
        }
        try:
            ready = onboard(selected=None, extra=ambient)
            assert ready["home"] == str(isolated) and ready["listen"] != target
            assert not paseo_home.exists()
            assert json.loads(call("--json", "list", selected=None, extra=ambient)) == []
            token_path = isolated / "runtime/local-credential"
            first_token = token_path.read_text()
            assert first_token and first_token != fixed_credential
            stop(isolated)
            onboard(selected=None, extra=ambient)
            assert token_path.read_text() not in ("", first_token, fixed_credential)
            child_env = {**env, **ambient}
            del child_env["PILSNER_PASSWORD"]
            result = subprocess.run(
                [binary, "--host", target, "list"], env=child_env, cwd=root,
                text=True, capture_output=True, timeout=5, stdin=subprocess.DEVNULL,
            )
            assert result.returncode == 1 and "requires PILSNER_PASSWORD" in result.stderr
            assert PRIVATE not in result.stdout + result.stderr
            sink.setblocking(False)
            try:
                connection, _ = sink.accept()
            except BlockingIOError:
                pass
            else:
                connection.close()
                raise AssertionError("unexpected connection to inherited Paseo destination")
        finally:
            stop(isolated)
    print("PASS: ambient Paseo settings ignored and local credentials rotate on every launch")

    blocked.mkdir(mode=0o755)
    blocked.chmod(0o755)
    onboard(selected=blocked, fail="DAEMON_HOME_UNSAFE")
    assert not list(blocked.iterdir())
    blocked.chmod(0o700)
    symlink = root / "home symlink"
    symlink.symlink_to(blocked, target_is_directory=True)
    onboard(selected=symlink, fail="DAEMON_HOME_UNSAFE")
    protected = root / "outside file"
    protected.write_text(PRIVATE)
    (blocked / "config.json").symlink_to(protected)
    onboard(selected=blocked, fail="DAEMON_HOME_UNSAFE")
    assert protected.read_text() == PRIVATE and not list(blocked.glob("runtime/*"))
    (blocked / "config.json").unlink()
    (blocked / "data").mkdir(mode=0o700)
    (blocked / "data/pilsner.db").symlink_to(protected)
    onboard(selected=blocked, fail="DAEMON_HOME_UNSAFE")
    assert protected.read_text() == PRIVATE and not (blocked / "runtime").exists()
    print("PASS: remote targets, launch scopes, and unsafe paths are rejected before setup")

    try:
        first = onboard()
        listen = first["listen"]
        assert first["action"] == "started" and first["pid"] > 1 and first["home"] == str(home)
        assert listen.startswith("127.0.0.1:") and int(listen.rsplit(":", 1)[1]) > 0
        log = home / "logs/daemon.log"
        assert first["logPath"] == str(log)
        for path, mode in ((home, 0o700), (home / "runtime", 0o700), (config, 0o600),
                           (home / "runtime/local-credential", 0o600), (log, 0o600)):
            assert stat.S_IMODE(path.stat().st_mode) == mode, path
        assert json.loads(config.read_bytes()) == {"listen": "127.0.0.1:0"}
        token = (home / "runtime/local-credential").read_text()
        assert token and token not in json.dumps(first)
        assert first["connection"] == {
            "type": "local_home",
            "statusCommand": ["pilsner", "--home", str(home), "daemon", "status"],
        }
        assert first["projectCommand"] == ["pilsner", "--home", str(home), "project", "create"]
        status = json.loads(call("--json", "daemon", "status"))
        assert status["status"] == "running" and status["pid"] == first["pid"]
        initial = config.read_bytes()
        mtime = config.stat().st_mtime_ns
        assert onboard() == {**first, "action": "already_running"}
        assert onboard("--listen", listen) == {**first, "action": "already_running"}
        assert onboard("--port", "0") == {**first, "action": "already_running"}
        onboard("--listen", "[::1]:0", fail="ONBOARD_LISTENER_MISMATCH")
        occupied_port = int(listen.rsplit(":", 1)[1])
        onboard("--port", str(1 if occupied_port != 1 else 2), fail="ONBOARD_LISTENER_MISMATCH")
        assert call("--quiet", "onboard") == f"{first['pid']}\n"
        assert call("--format", "yaml", "onboard").startswith("---\n")
        assert "same --home" in call("onboard")
        assert config.read_bytes() == initial and config.stat().st_mtime_ns == mtime

        # Reuse must not parse, repair or reload a changed config.
        config.write_text(PRIVATE)
        assert onboard() == {**first, "action": "already_running"}
        assert onboard("--listen", listen) == {**first, "action": "already_running"}
        onboard("--listen", "[::1]:0", fail="ONBOARD_LISTENER_MISMATCH")
        assert config.read_text() == PRIVATE
        config.write_bytes(initial)
        assert not marker.exists()
        print("PASS: fresh home, authenticated loopback, connection guidance and live reuse")

        other = root / "other home"
        try:
            parallel = onboard(selected=None, extra={"PILSNER_HOME": str(other)})
            assert parallel["pid"] != first["pid"] and parallel["listen"] != listen
            assert json.loads(call("--json", "daemon", "status", selected=other))["serverId"] != status["serverId"]
            assert not (isolated / "runtime/endpoint.json").exists()
            assert onboard() == {**first, "action": "already_running"}
        finally:
            stop(other)
        print("PASS: isolated homes start distinct daemons without touching the default home")
    finally:
        stop(home)

    # Preserve every byte of a stopped home's supported configuration.
    custom = b'{ "listen" : "[::1]:0", "trustedWorkspaces": [] }\n'
    config.write_bytes(custom)
    onboard("--port", "0", fail="ONBOARD_LISTENER_MISMATCH")
    assert config.read_bytes() == custom and not (home / "runtime/endpoint.json").exists()
    try:
        started = onboard("--listen", "[::1]:0")
        assert started["action"] == "started" and started["listen"].startswith("[::1]:")
        assert config.read_bytes() == custom
    finally:
        stop(home)

    def fresh_port():
        with socket.create_server(("127.0.0.1", 0)) as probe:
            return str(probe.getsockname()[1])

    for flag, as_port in (("--port", True), ("--listen", False)):
        explicit_home = root / f"fresh {flag}"
        chosen = fresh_port()
        listen = "127.0.0.1:" + chosen
        try:
            row = onboard(flag, chosen if as_port else listen, "--timeout", "10", selected=explicit_home)
            assert row["action"] == "started" and row["listen"] == listen
            assert json.loads((explicit_home / "config.json").read_bytes()) == {"listen": listen}
            assert onboard("--listen", chosen, selected=explicit_home) == {**row, "action": "already_running"}
        finally:
            if (explicit_home / "runtime/endpoint.json").exists():
                stop(explicit_home)

    unset = b'{ "trustedWorkspaces": [] }\n'
    config.write_bytes(unset)
    try:
        chosen = fresh_port()
        row = onboard("--port", chosen)
        assert row["listen"] == "127.0.0.1:" + chosen
        assert config.read_bytes() == unset
    finally:
        if (home / "runtime/endpoint.json").exists():
            stop(home)
    with socket.create_server(("127.0.0.1", 0)) as occupied:
        onboard("--port", str(occupied.getsockname()[1]), fail="DAEMON_START_FAILED")
        assert config.read_bytes() == unset and not (home / "runtime/endpoint.json").exists()
    print("PASS: explicit listener and shorthand, active/saved conflicts, and fixed-port bind failure")

    try:
        # The usual fixed port is not needed by a home without a saved listener.
        started = onboard()
        assert started["action"] == "started" and started["listen"].startswith("127.0.0.1:")
        assert started["listen"] != "127.0.0.1:7878"
        assert config.read_bytes() == unset
    finally:
        stop(home)

    def reject_document(document, code):
        config.write_bytes(document)
        call("--json", "onboard", fail=code)
        assert config.read_bytes() == document
        assert not (home / "runtime/endpoint.json").exists()

    reject_document(PRIVATE.encode(), "ONBOARD_CONFIG_UNAVAILABLE")
    password = root / "password"
    password.write_text(PRIVATE)
    reject_document(json.dumps({
        "listen": "0.0.0.0:0", "allowRemote": True, "passwordFile": str(password),
    }).encode(), "ONBOARD_LOOPBACK_REQUIRED")
    with socket.create_server(("127.0.0.1", 0)) as occupied:
        reject_document(json.dumps({
            "listen": f"127.0.0.1:{occupied.getsockname()[1]}",
        }).encode(), "DAEMON_START_FAILED")
    with socket.create_server(("127.0.0.1", 0)) as relay:
        reject_document(json.dumps({
            "listen": "127.0.0.1:0", "relayUrl": f"ws://127.0.0.1:{relay.getsockname()[1]}",
        }).encode(), "ONBOARD_RELAY_CONFIGURED")
        relay.setblocking(False)
        try:
            connected, _ = relay.accept()
        except BlockingIOError:
            pass
        else:
            connected.close()
            raise AssertionError("onboard contacted the configured relay")

    config.write_bytes(custom)
    runtime = home / "runtime"
    endpoint = runtime / "endpoint.json"
    with (runtime / "host.lock").open("rb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        endpoint.write_text(json.dumps({"listen": "0.0.0.0:12345", "pid": os.getpid(),
                                        "serverId": PRIVATE}))
        endpoint.chmod(0o600)
        onboard("--timeout", "0.2", fail="ONBOARD_LOOPBACK_REQUIRED")
    endpoint.unlink()
    for lock_path, error in (
        (runtime / "lifecycle.lock", "DAEMON_LIFECYCLE_BUSY"),
        (home / "config.lock", "ONBOARD_CONFIG_UNAVAILABLE"),
        (runtime / "host.lock", "DAEMON_NOT_READY"),
    ):
        with lock_path.open("rb") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            call("--json", "onboard", "--timeout", "0.2", fail=error)
            assert config.read_bytes() == custom
    assert not marker.exists()
    print("PASS: existing settings preserved; invalid config, public bind, relay and competing locks refused")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-onboard-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
