#!/usr/bin/env python3
"""Exercise graphical skill selection against disposable provider homes."""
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

CATALOG = ["pilsner", "pilsner-advisor", "pilsner-committee", "pilsner-handoff", "pilsner-help"]
A, B = CATALOG[1:3]
FEATURE = "skillManagement"


def custom(*skills):
    return {"mode": "custom", "skills": list(skills)}


def call(wire, action, *, denied=False, **fields):
    request_id = str(uuid4())
    method = "agent.skills." + action
    wire.send(method + ".request", requestId=request_id, **fields)
    result = wire.receive("rpc_error" if denied else method + ".response", request_id, timeout=20)
    assert result["requestId"] == request_id, result
    if denied:
        assert result["requestType"] == method + ".request" and result["error"], result
    return result


def status(result, state, selection, installed, operations=None):
    assert result["state"] == state and result["selection"] == selection, result
    assert result["available"] == CATALOG and result["installed"] == list(installed), result
    if operations is not None:
        assert result["ops"] == operations, result
    return result


def exercise(binary, root, sdk):
    os_home, daemon_home, legacy_home = (root / name for name in ("os-home", "daemon", "paseo"))
    for path in (os_home, daemon_home, legacy_home):
        path.mkdir(mode=0o700)
    assert root.resolve() in os_home.resolve().parents and os_home != daemon_home
    legacy_config = legacy_home / "config.json"
    legacy_config.write_text("private synthetic Paseo settings\n")
    roots = [os_home / path for path in (".agents/skills", ".claude/skills", ".gemini/config/skills")]
    password = "fixture-password-" + uuid4().hex
    password_file = daemon_home / "password"
    password_file.write_text(password)
    config = {"listen": "127.0.0.1:0", "passwordFile": str(password_file),
              "providers": {name: {"disabled": True, "probe": False}
                            for name in ("codex", "claude", "opencode", "omp", "pi", "copilot")}}
    config_file = daemon_home / "config.json"
    config_file.write_text(json.dumps(config))
    env = {"HOME": str(os_home), "PASEO_HOME": str(legacy_home), "PILSNER_HOME": str(daemon_home),
           "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8",
           "USERPROFILE": str(os_home)}
    (root / "not-a-skill-root").mkdir()
    outside = root / "not-a-skill-root"
    outside_note = outside / "SKILL.md"
    outside_note.write_text("foreign contents\n")

    def owned(skill):
        entries = []
        for destination in roots:
            path = destination / skill
            assert path.is_dir() and not path.is_symlink(), path
            source = path / "SKILL.md"
            assert source.is_file() and not source.is_symlink(), source
            text = source.read_bytes()
            assert text and skill.encode() in text, source
            entries.append(text)
        assert len(set(entries)) == 1
        return entries[0]

    def absent(skill):
        assert all(not (path / skill).exists() for path in roots), skill

    def credential():
        return (daemon_home / "runtime/local-credential").read_text().strip()

    def connect(endpoint, *, owner=True):
        wire = Wire(endpoint, credential(), str(uuid4()))
        assert (wire.server_info["features"].get(FEATURE) is True) is owner
        return wire

    legacy = custom("paseo-advisor", "paseo-committee")
    chosen = custom(A, B)
    with FixtureHost(binary, daemon_home, env) as daemon:
        endpoint = daemon.start()["listen"]
        with connect(endpoint) as wire:
            status(call(wire, "get_status"), "not-installed", {"mode": "all"}, (),
                   [{"kind": "add", "name": name} for name in CATALOG])
            assert all(not path.exists() for path in roots), "Status created provider directories"
            with PasswordWire(endpoint, password) as guest:
                for action, data in [
                    ("get_status", {}), ("reconcile", {}), ("uninstall", {}),
                    ("import_legacy_selection", {"selection": legacy}),
                    ("save_selection", {"selection": chosen}),
                ]:
                    call(guest, action, denied=True, **data)
            assert all(not path.exists() for path in roots), "A denied call wrote provider files"
            imported = call(wire, "import_legacy_selection", selection=legacy)
            assert imported["imported"] is True and imported["selection"] == chosen, imported
            second = call(wire, "import_legacy_selection", selection=custom("paseo-help"))
            assert second["imported"] is False and second["selection"] == chosen, second
            assert all(not path.exists() for path in roots), "Import installed skills"
            call(wire, "save_selection", selection=custom("paseo-advisor"), denied=True)
            call(wire, "save_selection", selection=custom("../not-a-skill-root"), denied=True)
            call(wire, "reconcile", path=str(outside), denied=True)

            # A non-Pilsner directory and a symlink at an intended destination
            # must never become managed. Use only paths under this fixture.
            for path in roots:
                path.mkdir(parents=True)
            roots[-1].rmdir()
            roots[-1].symlink_to(outside, target_is_directory=True)
            call(wire, "reconcile", denied=True)
            assert roots[-1].is_symlink() and sorted(path.name for path in outside.iterdir()) == ["SKILL.md"]
            roots[-1].unlink()
            roots[-1].mkdir()
            legacy_skill = roots[0] / "paseo-advisor"
            legacy_skill.mkdir()
            legacy_file = legacy_skill / "SKILL.md"
            legacy_file.write_text("legacy provider skill\n")
            collision = roots[1] / A
            collision.mkdir()
            foreign = collision / "SKILL.md"
            foreign.write_text("user owns this directory\n")
            call(wire, "reconcile", denied=True)
            assert foreign.read_text() == "user owns this directory\n"
            foreign.unlink()
            collision.rmdir()

            link = roots[2] / A
            link.symlink_to(outside, target_is_directory=True)
            call(wire, "reconcile", denied=True)
            assert link.is_symlink() and outside_note.read_text() == "foreign contents\n"
            link.unlink()

            status(call(wire, "reconcile"), "up-to-date", chosen, (A, B), [])
            original = owned(A)
            original_b = owned(B)
            assert legacy_file.read_text() == "legacy provider skill\n"
            active = roots[0] / A / "SKILL.md"
            active.write_text("user edited the managed skill\n")
            drift = status(call(wire, "get_status"), "drift", chosen, (A, B))
            assert {"kind": "update", "name": A} in drift["ops"], drift
            call(wire, "reconcile", denied=True)
            call(wire, "uninstall", denied=True)
            assert active.read_text() == "user edited the managed skill\n"
            assert owned(B) == original_b
            active.write_bytes(original)

            note = roots[0] / A / "user-notes.txt"
            note.write_text("unowned content within a formerly clean directory\n")
            assert call(wire, "get_status")["state"] == "drift"
            call(wire, "uninstall", denied=True)
            assert note.read_text() == "unowned content within a formerly clean directory\n"
            note.unlink()

            next_selection = custom(A)
            preview = call(wire, "save_selection", selection=next_selection)
            assert preview["selection"] == chosen, preview
            assert preview["confirmationRequired"] == {"removals": [B]}, preview
            assert owned(B) == original_b
            wrong = call(wire, "save_selection", selection=next_selection, confirmedRemovals=[A])
            assert wrong["confirmationRequired"] == {"removals": [B]}, wrong
            confirmed = call(wire, "save_selection", selection=next_selection, confirmedRemovals=[B])
            status(confirmed, "up-to-date", next_selection, (A,), [])
            assert confirmed["confirmationRequired"] is None
            absent(B)

        missing = roots[-1] / A
        shutil.rmtree(missing)
        endpoint = daemon.restart()["listen"]
        assert not missing.exists(), "Restart reconciled skills without an explicit request"
        with connect(endpoint) as wire:
            resumed = call(wire, "get_status")
            assert resumed["state"] == "drift" and resumed["selection"] == next_selection, resumed
            status(call(wire, "reconcile"), "up-to-date", next_selection, (A,), [])
            assert owned(A) == original
            status(call(wire, "uninstall"), "not-installed", next_selection, ())
            absent(A)
            assert legacy_file.read_text() == "legacy provider skill\n"

        endpoint = daemon.restart()["listen"]
        with connect(endpoint) as wire:
            status(call(wire, "get_status"), "not-installed", next_selection, ())
            absent(A)
        if sdk:
            node = shutil.which("node")
            assert node, "Pinned SDK qualification requires Node"
            subprocess.run([node, Path(__file__).with_name("agent_skills_codec.mjs"), *sdk, endpoint],
                           check=True, timeout=180, cwd=root,
                           env=env | {"SKILLS_FIXTURE_CREDENTIAL": credential()})
        config.update({"listen": "0.0.0.0:0", "allowRemote": True})
        config_file.write_text(json.dumps(config))
        remote = daemon.restart()["listen"]
        with connect("127.0.0.1:" + remote.rsplit(":", 1)[1], owner=False) as wire:
            call(wire, "get_status", denied=True)
            call(wire, "reconcile", denied=True)
        absent(A)
        assert legacy_config.read_text() == "private synthetic Paseo settings\n"
        assert legacy_file.read_text() == "legacy provider skill\n"
        assert outside_note.read_text() == "foreign contents\n"
    print("PASS: skill selection, ownership, confirmation, drift, uninstall and restart")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sdk", nargs=3, type=Path,
                        metavar=("WORKSPACE_WITH_DEPS", "PASEO_0_20_1", "PASEO_MAIN"))
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-agent-skills-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve(),
                 [path.resolve(strict=True) for path in args.sdk] if args.sdk else None)
