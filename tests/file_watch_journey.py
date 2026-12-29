#!/usr/bin/env python3
"""Exercise file observations over two independent loopback WebSocket connections."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


UPDATE = "fs.file.update"
DIFF_UPDATE = "checkout_diff_update"


def subscription(wire, workspace, path, identifier=None):
    request = str(uuid4())
    legacy = {} if identifier is None else {"subscriptionId": identifier}
    wire.send("fs.file.subscribe.request", cwd=str(workspace), path=path, requestId=request, **legacy)
    result = wire.receive("fs.file.subscribe.response", request, timeout=10)
    assert set(result) == {"requestId", "subscriptionId", "initial"}, result
    identifier = result["subscriptionId"]
    assert isinstance(identifier, str) and identifier, result
    return identifier, result["initial"]


def stop(wire, method, identifier):
    request = str(uuid4())
    wire.send(method + ".request", subscriptionId=identifier, requestId=request)
    assert wire.receive(method + ".response", request, timeout=10, reject_unexpected=(UPDATE,)) == {
        "subscriptionId": identifier, "requestId": request,
    }


def update(wire, expected_id, reason):
    try:
        result = wire.receive(UPDATE, timeout=10)
    except TimeoutError:
        raise AssertionError(f"Missing file update: {reason}") from None
    assert set(result) == {"subscriptionId", "version"} and result["subscriptionId"] == expected_id, (
        reason, expected_id, result,
    )
    return result["version"]


def ready(version, workspace, path, size):
    assert version.get("status") == "ready", version
    assert (version["status"], version["cwd"], version["path"], version["size"]) == (
        "ready", str(workspace), path, size,
    ), version
    assert isinstance(version["modifiedAt"], str) and version["modifiedAt"], version
    assert version.get("kind") == "text" and version.get("mimeType") == "text/plain", version
    assert isinstance(version.get("revision"), str) and version["revision"], version
    assert "content" not in version, "Watch exposed file bytes"
    return version["revision"]


def missing(version, workspace, path):
    assert version == {"status": "missing", "cwd": str(workspace), "path": path}, version


def quiet(wire, reason, *, kind=UPDATE, timeout=3):
    try:
        result = wire.receive(kind, timeout=timeout)
    except TimeoutError:
        return
    raise AssertionError(f"Unexpected {kind} after {reason}: {result}")



def legacy_collision(wire, workspace, watch_path):
    shared = "legacy-watch"
    path = workspace / watch_path
    path.write_bytes(b"initial")
    sid, initial = subscription(wire, workspace, watch_path, shared)
    assert sid == shared
    ready(initial, workspace, watch_path, 7)
    request = str(uuid4())
    wire.send("subscribe_checkout_diff_request", cwd=str(workspace),
              compare={"mode": "uncommitted"}, subscriptionId=shared, requestId=request)
    initial_diff = wire.receive("subscribe_checkout_diff_response", request, timeout=10)
    assert initial_diff["subscriptionId"] == shared and initial_diff["error"] is None, initial_diff

    stop(wire, "fs.file.unsubscribe", shared)
    path.write_bytes(b"only the diff remains")
    try:
        diff = wire.receive(DIFF_UPDATE, timeout=6, reject_unexpected=(UPDATE,))
    except TimeoutError:
        raise AssertionError("Typed file unsubscribe also removed the same-ID legacy diff") from None
    assert diff["subscriptionId"] == shared and diff["error"] is None, diff
    assert watch_path in {item["path"] for item in diff["files"]}, diff

    sid, initial = subscription(wire, workspace, watch_path, shared)
    assert sid == shared
    ready(initial, workspace, watch_path, 21)
    wire.send("unsubscribe_checkout_diff_request", subscriptionId=shared)
    # Legacy diff unsubscribe has no ack. A following request orders the edit
    # after the server has processed it.
    request = str(uuid4())
    wire.send("file_explorer_request", cwd=str(workspace), path=".", mode="list", requestId=request)
    assert wire.receive("file_explorer_response", request, timeout=10)["error"] is None
    path.write_bytes(b"still watching the file")
    ready(update(wire, shared, "legacy diff unsubscribe left the same-ID file intact"),
          workspace, watch_path, 23)
    quiet(wire, "typed legacy diff unsubscribe", kind=DIFF_UPDATE)
    stop(wire, "subscription.release", shared)

def exercise(binary, root):
    home, workspace = root / "home", root / "workspace"
    for directory in (home, workspace):
        directory.mkdir(mode=0o700)
    config = home / "config.json"
    config.touch(mode=0o600)
    config.write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {provider: {"disabled": True}
                      for provider in ("claude", "codex", "copilot", "opencode", "pi", "omp")},
    }), encoding="utf-8")
    env = {"HOME": str(root), "TMPDIR": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1", "TOKIO_WORKER_THREADS": "2"}
    name, peer_name = "observed.txt", "later.txt"
    watched = workspace / name
    watched.write_bytes(b"before")
    legacy_name = "tracked.txt"
    (workspace / legacy_name).write_bytes(b"initial")
    for args in [
        ("init", "-q", "--initial-branch=main"),
        ("add", legacy_name),
        ("-c", "user.name=Watch Fixture", "-c", "user.email=watch@example.invalid",
         "commit", "-qm", "Initial"),
    ]:
        subprocess.run(["git", *args], env=env, cwd=workspace, check=True,
                       capture_output=True, timeout=20)

    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        credential = (home / "runtime/local-credential").read_text().strip()
        result = subprocess.run([binary, "--home", home, "--json", "workspace", "create", workspace],
                                env=env, cwd=workspace, capture_output=True, timeout=60)
        assert result.returncode == 0, "Could not register the disposable workspace"
        with Wire(endpoint["listen"], credential, "file-watch-a") as owners, \
             Wire(endpoint["listen"], credential, "file-watch-b") as peer:
            released, before = subscription(owners, workspace, name)
            remaining, duplicate = subscription(owners, workspace, name)
            peer_id, peer_initial = subscription(peer, workspace, peer_name)
            assert len({released, remaining, peer_id}) == 3, "File watches did not get distinct IDs"
            old_revision = ready(before, workspace, name, 6)
            assert before == duplicate
            missing(peer_initial, workspace, peer_name)

            # A valid connection cannot release another connection's watch.
            stop(peer, "subscription.release", remaining)
            stop(owners, "subscription.release", released)
            observed_times = watched.stat()
            watched.write_bytes(b"edited")
            os.utime(watched, ns=(observed_times.st_atime_ns, observed_times.st_mtime_ns))
            edited = update(owners, remaining, "external same-size edit after release")
            changed = ready(edited, workspace, name, 6)
            assert changed != old_revision, "Same-size content change was missed"
            # A peer update acts as a delivery barrier for an unrelated path.
            (workspace / peer_name).write_bytes(b"peer-only")
            ready(update(peer, peer_id, "creation of initially missing peer file"), workspace, peer_name, 9)

            watched.unlink()
            missing(update(owners, remaining, "external deletion"), workspace, name)
            staged = workspace / "staged.txt"
            staged.write_bytes(b"fresh copy")
            staged.replace(watched)
            recreated = update(owners, remaining, "external recreation")
            assert ready(recreated, workspace, name, 10) != changed

            stop(peer, "fs.file.unsubscribe", remaining)
            watched.write_bytes(b"still observed")
            ready(update(owners, remaining, "foreign unsubscribe did not cancel watch"), workspace, name, 14)
            stop(owners, "fs.file.unsubscribe", remaining)
            watched.write_bytes(b"leave us alone")
            quiet(owners, "local unsubscribe")
            stop(peer, "subscription.release", peer_id)
            (workspace / peer_name).write_bytes(b"not watched")
            quiet(peer, "local release")
            legacy_collision(owners, workspace, legacy_name)
    print("PASS: two-socket file observations, external edits/deletion/recreation, ownership, typed cancellation, and release")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pilsner-file-watch-") as directory:
        exercise(args.binary.resolve(strict=True), Path(directory).resolve())
