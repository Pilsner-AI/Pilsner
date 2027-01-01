#!/usr/bin/env python3
"""Drive the real host and Rust receipt adapter against a loopback APNs server."""
from contextlib import closing, contextmanager
import json
from pathlib import Path
from queue import Queue
import shutil
import sqlite3
import subprocess
import sys
import tempfile
from threading import Thread

from mobile_push_adapter_journey import wait
from mobile_push_fcm_journey import adapter, adapter_test_binary, assert_no_delivery, push_host


TOKEN = "apns:" + "0123456789abcdef" * 4


@contextmanager
def apns(root, env):
    key, public, profile = (root / name for name in ("synthetic.p8", "public.pem", "profile.json"))
    subprocess.run(["openssl", "genpkey", "-algorithm", "EC", "-pkeyopt",
                    "ec_paramgen_curve:prime256v1", "-out", key], env=env, check=True, timeout=10)
    key.chmod(0o600)
    subprocess.run(["openssl", "pkey", "-in", key, "-pubout", "-out", public],
                   env=env, check=True, timeout=10)
    profile.write_text(json.dumps({"apns": {
        "team_id": "TEAMID0000", "key_id": "KEYID00000", "topic": "example.invalid.fixture",
        "key_file": str(key), "environment": "sandbox",
    }}))
    profile.chmod(0o600)
    node = shutil.which("node")
    assert node, "Node.js is required for the offline HTTP/2 fixture"
    fixture = Path(__file__).resolve().with_name("mobile_push_apns_fixture.mjs")
    with subprocess.Popen([node, fixture, TOKEN.removeprefix("apns:"), public],
                          env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          text=True) as child:
        messages = Queue()

        def read():
            for line in child.stdout:
                messages.put(json.loads(line))
            messages.put(None)

        reader = Thread(target=read)
        reader.start()
        try:
            address = messages.get(timeout=10)
            assert isinstance(address, str) and address.startswith("127.0.0.1:")
            yield {"PILSNER_APNS_FIXTURE": address,
                   "PILSNER_APNS_FIXTURE_PROFILE": str(profile)}, messages
            assert child.poll() is None, "APNs fixture exited unexpectedly"
        finally:
            if child.poll() is None:
                child.terminate()
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=5)
                raise
            finally:
                reader.join(timeout=5)


def exercise(binary, adapter_test, root):
    with push_host(binary, root, TOKEN) as (env, socket, status, finish_agent, _), \
            apns(root, env) as (fixture_env, requests), \
            adapter(adapter_test, env, socket, fixture_env, "loopback_apns_adapter"):
        database = (socket.parent.parent / "data/pilsner.db").as_uri() + "?mode=ro"

        def outbox():
            with closing(sqlite3.connect(database, uri=True)) as db:
                return db.execute("""
                    SELECT requires_receipt, attempts, completed_ms IS NOT NULL, outcome, last_error,
                        (SELECT count(*) FROM mobile_push_targets WHERE event_id=o.id)
                    FROM mobile_push_outbox o ORDER BY rowid
                """).fetchall()

        assert outbox() == []
        first = finish_agent("Private APNs retry fixture title")
        assert requests.get(timeout=15) == [1, True, 403]
        assert requests.get(timeout=15) == [2, True, 503]
        wait(lambda: outbox() == [(1, 1, 0, None, "provider_unavailable", 1)],
             "the two APNs requests did not produce one pending outbox attempt")
        assert requests.get(timeout=15) == [3, True, 200]
        accepted = (1, 2, 1, "accepted", None, 0)
        wait(lambda: outbox() == [accepted], "the host did not persist APNs acceptance")
        assert status() == {"devices": 1, "pending": 0, "receipts": 0, "handedOff": 0,
                            "accepted": 1, "failed": 0, "lastError": None}

        second = finish_agent("Private APNs rejection fixture title")
        assert second != first
        assert requests.get(timeout=15) == [4, True, 410]
        rejected = (1, 1, 1, "failed", "invalid_device", 0)
        wait(lambda: outbox() == [accepted, rejected], "the host did not persist APNs rejection")
        # A definitive APNs rejection retires the exact device in the same transaction.
        assert status() == {"devices": 0, "pending": 0, "receipts": 0, "handedOff": 0,
                            "accepted": 1, "failed": 1, "lastError": "invalid_device"}
        assert finish_agent("Private APNs revoked fixture title") not in (first, second)
        assert_no_delivery(requests)
        assert outbox() == [accepted, rejected]
    print("PASS: APNs 403 refreshed the bearer, 503 persisted retry, 200 accepted, "
          "410 retired the device and prevented any further delivery")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: mobile_push_apns_journey.py PILSNER")
    adapter_test = adapter_test_binary()
    with tempfile.TemporaryDirectory(prefix="push-apns-") as scratch:
        exercise(Path(sys.argv[1]).resolve(strict=True), adapter_test, Path(scratch))
