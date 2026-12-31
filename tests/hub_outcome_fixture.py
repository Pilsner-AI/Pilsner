"""Helpers for observing terminal outcomes from a real loopback worker."""

from contextlib import closing
import json
import sqlite3
import time
from urllib.parse import urlsplit
from uuid import UUID

from hub_login_journey import await_hub_address, child
from scheduled_swarm_journey import wait_for


def stop_hub(process):
    process.terminate()
    process.wait(timeout=15)


def restart_hub(stack, binary, root, env, credentials, db, admin, origin):
    address = urlsplit(origin).netloc
    hub = stack.enter_context(child(
        [binary.with_name("pilsner-hub"), "--database", db, "--bind", address],
        root, {**env, "PILSNER_HUB_BOOTSTRAP_TOKEN": admin}, credentials,
    ))
    assert await_hub_address(hub, time.monotonic() + 30, credentials) == address
    return hub


def outcome_row(path, run):
    with closing(sqlite3.connect(path)) as db:
        rows = db.execute(
            "SELECT f.local_run_id,f.outcome,f.reported_ms,f.delivery_id,f.delivery_state,r.state,r.details "
            "FROM workflow_outcomes f JOIN runs r ON r.id=f.run_id WHERE f.run_id=?",
            (run,),
        ).fetchall()
    [row] = rows
    return row


def confirm_outcome(path, origin, worker, run, local, status):
    from hub_experiment_journey import http

    report = wait_for(
        lambda: outcome_row(path, run), lambda row: row[1] is not None, seconds=45,
    )
    assert report[:2] == (local, status), report
    assert report[2] > 0 and str(UUID(report[3])) != run and report[4] == "ready"
    assert report[5] == "succeeded" and local in json.loads(report[6]).values()
    worker_path = f"/v1/workers/{worker['id']}"
    payload = {"local_run_id": local, "outcome": status}
    http(origin, worker_path + f"/runs/{run}/outcome", worker["token"], payload, status=204)
    different = "failed" if status != "failed" else "completed"
    http(origin, worker_path + f"/runs/{run}/outcome", worker["token"],
         {**payload, "outcome": different}, status=409)
    assert all(job["run_id"] != run for job in http(
        origin, worker_path + "/scheduled-outcomes", worker["token"], method="GET",
    ))
    assert outcome_row(path, run) == report
    return report


def expire_outcome_window(path, origin, worker, run, local, status):
    from hub_experiment_journey import http

    prior = outcome_row(path, run)
    with closing(sqlite3.connect(path)) as db, db:
        assert db.execute("UPDATE workflow_outcomes SET expires_ms=0 WHERE run_id=?", (run,)).rowcount == 1
    http(origin, f"/v1/workers/{worker['id']}/runs/{run}/outcome", worker["token"],
         {"local_run_id": local, "outcome": status}, status=404)
    expired = outcome_row(path, run)
    assert expired[:4] == prior[:4] and expired[5:] == prior[5:]
    assert expired[4] in ("ready", "failed")


def confirm_local_ack(home, run, *, seconds=10):
    def tracked():
        with closing(sqlite3.connect(home / "automation/schedules.db")) as db:
            return db.execute("SELECT count(*) FROM hub_workflow_outcomes WHERE run=?", (run,)).fetchone()[0]

    assert wait_for(tracked, lambda count: count == 0, seconds=seconds) == 0


def confirm_review_notice(path, run):
    def notices():
        with closing(sqlite3.connect(path)) as db:
            return db.execute(
                "SELECT kind FROM workflow_notices WHERE run_id=?", (run,),
            ).fetchall()
    assert wait_for(notices, bool, seconds=30) == [("review_needed",)]
