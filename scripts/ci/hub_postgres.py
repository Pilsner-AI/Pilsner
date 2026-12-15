#!/usr/bin/env python3
"""Run the external Hub tests in distinct databases on a disposable Unix socket."""
import os
from pathlib import Path
import subprocess
import tempfile
import time
import uuid

from check_storage import check

IMAGE = "postgres:16.16-alpine"
CASES = {
    "calendar": "postgres_calendar_catches_up_once_across_connections_and_restart",
    "reply": "postgres_reply_claim_is_durable_and_exclusive",
    "leases": "postgres_keeps_receipts_runs_and_worker_leases_across_connections",
    "events": "postgres_review_and_replay_is_scoped_private_and_durable",
    "association": "postgres_signed_association_filters_survive_restart",
}


def docker(*args, required=True, timeout=60):
    return subprocess.run(["docker", *args], text=True, capture_output=True, timeout=timeout, check=required)


def run(base):
    sock = base / "socket"
    sock.mkdir()
    # The owner-only parent protects the socket. Never let the container
    # entry point chown the bind mount or set a sticky bit on the host.
    sock.chmod(0o777)
    ident = "pilsner-hub-pg-" + uuid.uuid4().hex[:12]
    mount = f"type=bind,src={sock},dst=/var/run/postgresql"
    try:
        docker("run", "-d", "--pull=never", "--name", ident, "--network=none",
               "--user", "postgres", "--mount", mount, "-e", "POSTGRES_HOST_AUTH_METHOD=trust",
               "-e", "POSTGRES_INITDB_ARGS=--no-sync", IMAGE, "-c", "listen_addresses=",
               "-c", "unix_socket_directories=/var/run/postgresql", timeout=180)
        deadline = time.monotonic() + 300
        next_status = 0
        while time.monotonic() < deadline:
            if time.monotonic() >= next_status:
                if docker("inspect", "--format", "{{.State.Status}}", ident).stdout.strip() != "running":
                    raise RuntimeError(docker("logs", "--tail", "12", ident).stderr)
                next_status = time.monotonic() + 5
            if ((sock / ".s.PGSQL.5432").exists()
                    and docker("exec", ident, "cat", "/proc/1/comm", required=False).stdout.strip() == "postgres"
                    and not docker("exec", ident, "pg_isready", "-h", "/var/run/postgresql",
                                   "-U", "postgres", required=False).returncode):
                break
            time.sleep(0.5)
        else:
            logs = docker("logs", "--tail", "8", ident, required=False)
            raise RuntimeError(f"PostgreSQL startup timed out: {logs.stderr}")
        print("PostgreSQL ready on the isolated fixture socket", flush=True)
        for db, case in CASES.items():
            docker("exec", ident, "createdb", "-h", "/var/run/postgresql", "-U", "postgres", db)
            env = dict(os.environ, PILSNER_TEST_POSTGRES_URL=f"host={sock} user=postgres dbname={db} sslmode=disable")
            result = subprocess.run(["cargo", "test", "--locked", "-p", "pilsner-hub", case, "--", "--ignored"],
                                    env=env, text=True, stdout=subprocess.PIPE, check=False, timeout=600)
            if result.returncode or f"{case} ... ok" not in result.stdout:
                raise RuntimeError(f"Missing passing test for {case}: {result.stdout[-2500:]}")
            print(f"PASS: {case}", flush=True)
    finally:
        # Limit cleanup to this fixture even if a busy engine misses the stop
        # deadline. Always request removal of its anonymous database volume.
        try:
            docker("stop", "--time", "15", ident, required=False)
        except subprocess.TimeoutExpired:
            pass
        removed = docker("rm", "--force", "-v", ident, required=False, timeout=180)
        if removed.returncode and "No such container" not in removed.stderr:
            raise RuntimeError(f"Could not remove {ident}: {removed.stderr}")


if __name__ == "__main__":
    check()
    with tempfile.TemporaryDirectory(prefix="pg-", dir=os.environ["PILSNER_CONTAINER_TMP"]) as temp:
        run(Path(temp))
