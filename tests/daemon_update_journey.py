#!/usr/bin/env python3
"""Exercise the signed Linux updater with two disposable builds and pinned codecs."""
import argparse
import base64
import fcntl
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import time
from uuid import uuid4

from daemon_password_journey import PasswordWire, ping
from mcp_voice_journey import Wire
from service_journey import eventually, stop_owned_worker

REQUEST = "daemon.update.request"
PROGRESS = "daemon.update.progress"
RESPONSE = "daemon.update.response"
FEATURE = "daemonSelfUpdate"
EXECUTABLES = ("pilsner", "pilsner-terminal-worker", "pilsner-mcp", "pilsner-automation",
               "pilsner-hub", "pilsner-hub-connector", "pilsner-relay")
DOCUMENTS = ("README.md", "LICENSE", "LICENSE-APACHE", "NOTICE")


class UpdatePasswordWire(PasswordWire):
    def _read(self, deadline):
        frame = super()._read(deadline)
        if frame.get("message", {}).get("payload", {}).get("status") == "server_info":
            self.server_info = frame["message"]["payload"]
        return frame


class UpdateWire(Wire):
    capture_inbound = {REQUEST}
    capture_outbound = {PROGRESS, RESPONSE}


def write_private(path, value):
    path.write_bytes(value)
    path.chmod(0o600)


def bundle(path, cli, worker):
    with tarfile.open(path, "w:gz", format=tarfile.USTAR_FORMAT, compresslevel=1) as archive:
        for name in (*EXECUTABLES, *DOCUMENTS):
            source = {"pilsner": cli, "pilsner-terminal-worker": worker}.get(name)
            info = tarfile.TarInfo(name)
            info.mode = 0o755 if name in EXECUTABLES else 0o644
            if isinstance(source, Path):
                info.size = source.stat().st_size
                with source.open("rb") as binary:
                    archive.addfile(info, binary)
            else:
                data = source or b"fixture\n"
                info.size = len(data)
                archive.addfile(info, io.BytesIO(data))


def exercise(args, root):
    old, new, worker = (Path(value).resolve() for value in (args.old, args.new, args.worker))
    version = lambda cli: subprocess.check_output([cli, "--version"], text=True, timeout=5).strip().split()[1]
    before, after = version(old), version(new)
    assert [int(part) for part in after.split(".")] > [int(part) for part in before.split(".")]
    old_home, home, install, state = (root / name for name in ("setup", "home", "install", "state"))
    workspace = root / "workspace"
    for directory in (home, install, state, workspace):
        directory.mkdir(mode=0o700)
    metadata, package, trust, private = (root / name for name in ("channel.json", "package", "trusted", "synthetic.pem"))
    password = "disposable-" + uuid4().hex
    write_private(home / "password", (password + "\n").encode())
    write_private(home / "config.json", json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(home / "password"),
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }).encode())
    subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", private], check=True)
    public = subprocess.check_output(["openssl", "pkey", "-in", private, "-pubout", "-outform", "DER"])
    assert public.startswith(bytes.fromhex("302a300506032b6570032100"))
    write_private(trust, public[-32:].hex().encode())

    def publish(executable, release, sequence, *, corrupt=False):
        bundle(package, executable, worker)
        package.chmod(0o600)
        name = f"pilsner-linux-x86_64-{release}-fixture{sequence}.tar.gz"
        now = int(time.time())
        with package.open("rb") as data:
            digest = hashlib.file_digest(data, "sha256").hexdigest()
        payload = json.dumps({
            "schema": 1, "product": "pilsner", "channel": "stable", "target": "linux-x86_64",
            "version": release, "sequence": sequence, "issued_at": now - 1, "expires_at": now + 900,
            "archive": {"file": name, "url": "https://updates.invalid/package.tar.gz",
                        "size": package.stat().st_size, "sha256": digest},
        }).encode()
        sign_input = root / "sign-input"
        write_private(sign_input, b"pilsner/update-metadata/v1\0" + payload)
        signature = subprocess.check_output(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", private,
                                             "-in", sign_input])
        if corrupt:
            signature = bytes([signature[0] ^ 1]) + signature[1:]
        write_private(metadata, json.dumps({
            "payload": base64.urlsafe_b64encode(payload).decode().rstrip("="), "signature": signature.hex(),
        }).encode())
        return name

    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "SHELL": "/bin/sh", "ENV": os.devnull,
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    def command(binary, runtime, *parts):
        result = subprocess.run([binary, "--home", runtime, "--json", *parts], env=env, cwd=workspace,
                                stdin=subprocess.DEVNULL, capture_output=True, timeout=75)
        assert result.returncode == 0, (parts[:2], result.stderr.decode())
        return json.loads(result.stdout)

    source = ("--metadata", metadata, "--trust-key", trust, "--state-dir", state)
    initial = publish(old, before, 1)
    command(old, old_home, "update", "check", *source)
    shutil.copyfile(package, state / initial)
    active = Path(command(old, old_home, "update", "install", *source, "--install-root", install)["active_cli"])
    config = home / "daemon-update.json"
    write_private(config, json.dumps({
        "installRoot": str(install), "stateDir": str(state), "trustKey": str(trust),
        "channel": "stable", "metadata": str(metadata), "package": str(package),
    }).encode())
    pointer = install / "installation.json"
    prior = pointer.read_bytes()
    runtime = home / "runtime"

    def cli(*parts):
        return command(active, home, *parts)

    def endpoint():
        path = runtime / "endpoint.json"
        return json.loads(path.read_bytes()) if path.exists() else None

    def credential():
        return (runtime / "local-credential").read_text().strip()

    def fail(wire, phases=(), **fields):
        request_id = str(uuid4())
        wire.send(REQUEST, requestId=request_id, **fields)
        for phase in phases:
            assert wire.receive(PROGRESS, request_id, 60)["phase"] == phase
        result = wire.receive(RESPONSE, request_id, 60)
        assert not result["success"] and result["error"]
        assert result["previousVersion"] is None and result["newVersion"] is None
        assert pointer.read_bytes() == prior
        return result["error"]

    first_phases = ("starting", "downloading")
    capture = []
    try:
        command(old, home, "daemon", "start")
        original = endpoint()
        with UpdateWire(original["listen"], credential(), str(uuid4())) as wire:
            assert wire.server_info["features"].get(FEATURE) is not True
            assert "unavailable" in fail(wire)
        command(old, home, "daemon", "stop")
        cli("daemon", "start")
        original = endpoint()
        local = credential()
        workspace_id = cli("workspace", "create", workspace)["id"]
        terminal = cli("terminal", "create", "--workspace", workspace_id, "--name", "Signed update fixture")
        terminal_id = terminal["id"]
        worker_record = runtime / "worker.json"
        worker_pid = json.loads(worker_record.read_bytes())["pid"]
        marker = "fixture_" + uuid4().hex

        def shell(line):
            cli("terminal", "send-keys", terminal_id, "-l", line, "--workspace", workspace_id)
            cli("terminal", "send-keys", terminal_id, "Enter", "--workspace", workspace_id)

        shell("UPDATE_FIXTURE=" + marker)
        with UpdatePasswordWire(original["listen"], password, protocol=True) as visitor:
            assert visitor.server_info["features"].get(FEATURE) is not True
            assert "local owner" in fail(visitor)

        with UpdateWire(original["listen"], local, str(uuid4())) as owner:
            assert owner.server_info["features"][FEATURE] is True
            assert "Invalid" in fail(owner, metadataUrl="https://updates.invalid/override")
            with (runtime / "lifecycle.lock").open("r+b") as held:
                fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
                assert "busy" in fail(owner)
            publish(new, after, 2, corrupt=True)
            assert "verify" in fail(owner, first_phases)
            publish(b"#!/bin/sh\nprintf 'pilsner wrong\\n'\n", after, 3)
            assert "verify" in fail(owner, (*first_phases, "installing"))
            publish(new, after, 2)
            assert "verify" in fail(owner, first_phases)
            assert endpoint() == original

        probe = root / "version-probe"
        publish(f"#!/bin/sh\ntouch '{probe}'\nsleep 2\nprintf 'pilsner {after}\\n'\n".encode(), after, 4)
        with UpdateWire(original["listen"], local, str(uuid4())) as owner:
            request_id = str(uuid4())
            owner.send(REQUEST, requestId=request_id)
            for phase in (*first_phases, "installing"):
                assert owner.receive(PROGRESS, request_id, 60)["phase"] == phase
            eventually("the replacement is probing its version", probe.exists, bool, timeout=20)
            with UpdateWire(original["listen"], local, str(uuid4())) as other:
                assert "busy" in fail(other)
        def unlocked():
            with (runtime / "lifecycle.lock").open("r+b") as lock:
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    return True
                except BlockingIOError:
                    return False
        eventually("the disconnected update drops its reservation", unlocked, bool, timeout=20)
        assert pointer.read_bytes() == prior and endpoint() == original

        # Capture the real wire failure without any private file contents in its frames.
        with UpdateWire(original["listen"], local, str(uuid4()), capture) as owner:
            publish(new, after, 5, corrupt=True)
            fail(owner, first_phases)
        publish(new, after, 6)
        with UpdateWire(original["listen"], local, str(uuid4()), capture) as owner, \
                UpdateWire(original["listen"], local, str(uuid4())) as observer:
            request_id = str(uuid4())
            owner.send(REQUEST, requestId=request_id)
            for phase in (*first_phases, "installing"):
                assert owner.receive(PROGRESS, request_id, 60)["phase"] == phase
            probe_id = str(uuid4())
            observer.send("ping", requestId=probe_id)
            observer.receive("pong", probe_id, timeout=10, reject_unexpected=(PROGRESS, RESPONSE))
            assert owner.receive(PROGRESS, request_id, 60)["phase"] == "complete"
            assert owner.receive(RESPONSE, request_id, 60) == {
                "requestId": request_id, "success": True, "error": None,
                "previousVersion": before, "newVersion": after,
            }
        replacement = eventually("updated daemon publishes its endpoint", endpoint,
                                 lambda row: row and row["pid"] != original["pid"], timeout=60)
        assert replacement["serverId"] == original["serverId"]
        assert replacement["listen"] == original["listen"]
        assert credential() != local
        with UpdateWire(replacement["listen"], credential(), str(uuid4())) as wire:
            assert wire.server_info["version"] == after
            assert wire.server_info["features"][FEATURE] is True
            ping(wire)
        assert cli("daemon", "status")["version"] == after
        active_install = command(old, old_home, "update", "status", "--install-root", install, "--trust-key", trust)
        assert active_install["active_version"] == after and pointer.read_bytes() != prior
        assert os.path.samefile(active_install["active_cli"], f"/proc/{replacement['pid']}/exe")
        assert json.loads(worker_record.read_bytes())["pid"] == worker_pid
        shell(r"""printf '\n%s\n' "$UPDATE_FIXTURE" """)
        eventually("existing terminal shell still owns its environment",
                   lambda: cli("terminal", "capture", terminal_id, "-S")["lines"],
                   lambda lines: marker in lines)
        if args.sdk:
            frames = root / "frames.json"
            frames.write_text(json.dumps(capture))
            subprocess.run(["node", Path(__file__).with_name("daemon_update_codec.mjs"), *args.sdk, frames],
                           check=True, timeout=180)
    finally:
        if endpoint() is not None:
            subprocess.run([old, "--home", home, "daemon", "stop"], env=env,
                           capture_output=True, timeout=45)
        stop_owned_worker(runtime / "worker.json")
        for entry in install.iterdir():
            if entry.is_dir():
                entry.chmod(0o700)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for field in ("old", "new", "worker"):
        parser.add_argument(field)
    parser.add_argument("--sdk", nargs=3, metavar=("DEPS", "PASEO_0201", "PASEO_MAIN"))
    with tempfile.TemporaryDirectory(prefix="pilsner-update-") as temp:
        exercise(parser.parse_args(), Path(temp).resolve())
    print("PASS: signed update, authorization, rollback refusal, cancellation, replacement, and terminal continuity")
