#!/usr/bin/env python3
"""Run the external Hub tests in distinct databases on a disposable Unix socket."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time
import uuid

from check_storage import check

IMAGE = "postgres:16.16-alpine"
CASES = {
    "idle": ("pilsner_hub", "store::idle::tests::postgres_idle_deadlines"),
    "worker_permissions": ("worker_permissions", "postgres_worker_permissions"),
    "worker_control": ("worker_control", "postgres_worker_self_control"),
    "enrollment": ("pilsner_hub", "store::enrollment::tests::postgres_enrollment"),
    "cli_login": ("pilsner_hub", "store::cli_login::tests::postgres_login_is_single_use_and_revocable"),
    "reply": ("pilsner_hub", "replies::tests::postgres_reply_claim_is_durable_and_exclusive"),
    "calendar": ("scheduling", "postgres_calendar_catches_up_once_across_connections_and_restart"),
    "leases": ("postgres", "postgres_keeps_receipts_runs_and_worker_leases_across_connections"),
    "events": ("events", "postgres_review_and_replay_is_scoped_private_and_durable"),
    "association": ("github_filters", "postgres_signed_association_filters_survive_restart"),
    "public_triggers": ("public_triggers", "postgres_trigger_exports_are_scoped_and_bounded"),
    "trigger_install": ("public_triggers", "postgres_public_install_is_scoped_idempotent_and_rejects_stale_replays"),
    "manual_runs": ("public_triggers", "postgres_public_manual_runs_are_scoped_and_durable"),
    "trigger_upgrade": ("public_triggers", "postgres_v5_preserves_trigger_revisions_across_backfill_pages"),
    "project_configuration": ("project_configuration", "postgres_project_bundle_validation_is_scoped_and_read_only"),
    "project_install": ("project_install", "postgres_project_install_and_manual_dispatch"),
    "project_sequence": ("project_install", "postgres_manual_sequence_preserves_receipt_and_runs_steps_in_order"),
    "sequence_output": ("project_install", "postgres_typed_sequence_checks_output_and_renders_successor_after_reopen"),
    "sequence_conditions": ("project_install", "postgres_manual_workflow_conditions_skip_jobs_and_preserve_receipts"),
    "sequence_routes": ("project_install", "postgres_project_output_routes_validate_exact_pairs_and_replay"),
    "sequence_values": ("project_install", "postgres_project_workflow_values_evaluate_and_replay"),
    "execution_mcp": ("project_install", "postgres_execution_mcp_finishes_scoped_sequence_steps"),
    "session_mcp": ("project_install", "postgres_session_mcp_binds_discovery_completion_and_recovery"),
    "execution_attachments": ("pilsner_hub", "http::attachments::tests::postgres_execution_attachments_are_receipt_scoped_and_bounded"),
    "chat_continuation": ("pilsner_hub", "ingress::chat_tests::postgres_signed_chat_continuation_and_reply_affinity"),
    "trigger_continuation": ("pilsner_hub", "store::continuation_tests::postgres_scoped_trigger_continuation"),
    "trigger_replies": ("pilsner_hub", "replies::tests::postgres_trigger_reply_outputs"),
    "trigger_implicit_replies": ("pilsner_hub", "replies::tests::postgres_implicit_trigger_replies_are_optional_and_scoped"),
    "trigger_native_options": ("pilsner_hub", "store::launch_catalog::tests::postgres_scoped_trigger_native_options"),
    "trigger_named_directory": ("pilsner_hub", "store::launch_catalog::tests::postgres_named_trigger_directory"),
    "trigger_reassignment": ("pilsner_hub", "store::continuation_tests::postgres_trigger_worker_reassignment"),
    "trigger_steering": ("pilsner_hub", "store::trigger_steering::tests::postgres_steering_uses_distinct_leases_and_recovers"),
    "trigger_mapped_steering": ("pilsner_hub", "store::trigger_steering::tests::postgres_mapped_trigger_steering"),
    "trigger_session_target": ("pilsner_hub", "store::activity::tests::postgres_trigger_session_target_is_activity_scoped"),
    "trigger_chat_tools": ("pilsner_hub", "replies::tests::postgres_trigger_chat_tool_grants"),
    "schema_references": ("project_install", "postgres_local_output_schema_refs_preserve_workflow_authority"),
    "sequence_upgrade": ("pilsner_hub", "store::projects::sequence::tests::postgres_sequence_v14_upgrade_preserves_jobs_and_receipts"),
    "sequence_grants": ("project_install", "postgres_manual_sequence_grant_loss_cannot_advance_or_replace_a_successor"),
    "sequence_deadlines": ("pilsner_hub", "store::projects::sequence::tests::postgres_sequence_deadlines_and_terminal_retries"),
    "project_inputs": ("project_install", "postgres_project_inputs_reject_without_creating_deliveries"),
    "project_composed": ("project_install", "postgres_project_composed_routes_validate_exact_pairs_and_replay"),
    "project_activity": ("project_activity", "postgres_project_activity"),
    "public_webhook": ("public_webhook", "postgres_public_webhook_rotation_checks_scope_and_replaces_secret"),
    "public_resources": ("public_resources", "postgres_public_resources_are_scoped_and_survive_reopen"),
}


def docker(*args, required=True, timeout=60):
    return subprocess.run(["docker", *args], text=True, capture_output=True, timeout=timeout, check=required)


def test_binaries(backup_only):
    # Compile once, before starting the server. Don't hold a database open
    # while waiting for Cargo's package cache between independent cases.
    command = ["cargo", "test", "--locked", "-p", "pilsner-hub", "--no-run",
               "--message-format=json-render-diagnostics"]
    if backup_only:
        command.extend(["--test", "backup"])
    output = subprocess.check_output(command, text=True)
    binaries = {}
    for line in output.splitlines():
        item = json.loads(line)
        if (item.get("reason") == "compiler-artifact" and item.get("executable")
                and item["profile"]["test"] and item["target"]["kind"] in (["lib"], ["test"])):
            binaries[item["target"]["name"]] = item["executable"]
    expected = {"backup"} if backup_only else {"backup", *(name for name, _ in CASES.values())}
    missing = expected - binaries.keys()
    if missing:
        raise RuntimeError(f"Missing Hub test executables: {sorted(missing)}")
    return binaries


def run_backup(base, sock, ident, binary):
    source, destination = "backup_source", "backup_restored"
    for db in [source, destination]:
        docker("exec", ident, "createdb", "-h", "/var/run/postgresql", "-U", "postgres", db)

    def fixture(db, test):
        env = dict(os.environ,
                   PILSNER_TEST_POSTGRES_URL=f"host={sock} user=postgres dbname={db} sslmode=disable",
                   PILSNER_HUB_BACKUP_FIXTURE_STATE=str(base / "backup.fixture"))
        result = subprocess.run([binary, "--ignored", "--exact", test],
                                env=env, text=True, stdout=subprocess.PIPE, check=False, timeout=120)
        if result.returncode or "test result: ok. 1 passed;" not in result.stdout:
            print(result.stdout[-2500:], flush=True)
            raise RuntimeError(f"PostgreSQL recovery test failed: {test}")
        print(f"PASS: {test}", flush=True)

    fixture(source, "postgres_backup_seed_v21")
    archive = "/tmp/hub-fixture.dump"
    docker("exec", ident, "sh", "-c",
           "umask 077; exec pg_dump -h /var/run/postgresql -U postgres -Fc -f /tmp/hub-fixture.dump backup_source",
           timeout=120)
    docker("exec", ident, "psql", "-X", "-v", "ON_ERROR_STOP=1",
           "-h", "/var/run/postgresql", "-U", "postgres", "-d", source, "-c",
           "INSERT INTO organizations VALUES ('post-snapshot','Only in source',0)")
    docker("exec", ident, "pg_restore", "--exit-on-error", "--single-transaction",
           "--no-owner", "--no-privileges", "-h", "/var/run/postgresql", "-U", "postgres",
           "-d", destination, archive, timeout=120)
    fixture(destination, "postgres_backup_restores_leases_receipts_and_migrates")


def run(base, binaries, backup_only):
    sock = base / "socket"
    sock.mkdir()
    # The owner-only parent protects the socket. Never let the container
    # entry point chown the bind mount or set a sticky bit on the host.
    sock.chmod(0o777)
    ident = "pilsner-hub-pg-" + uuid.uuid4().hex[:12]
    mount = f"type=bind,src={sock},dst=/var/run/postgresql"
    try:
        # Creation and start are separate: when the CLI loses a start reply,
        # inspect this same container rather than submitting another launch.
        docker("create", "--pull=never", "--name", ident, "--network=none",
               "--user", "postgres", "--mount", mount, "-e", "POSTGRES_HOST_AUTH_METHOD=trust",
               "-e", "POSTGRES_INITDB_ARGS=--no-sync", IMAGE, "-c", "listen_addresses=",
               "-c", "unix_socket_directories=/var/run/postgresql",
               "-c", "log_line_prefix=%d %e ", "-c", "log_min_error_statement=panic",
               "-c", "log_error_verbosity=terse", timeout=300)
        try:
            docker("start", ident, timeout=180)
        except subprocess.TimeoutExpired:
            print("Docker start reply delayed; checking the existing container", flush=True)
        deadline = time.monotonic() + 300
        next_status = 0
        while time.monotonic() < deadline:
            if time.monotonic() >= next_status:
                status = docker("inspect", "--format", "{{.State.Status}}", ident).stdout.strip()
                if status not in ("created", "running"):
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
        failed = []
        for db, (target, case) in ({} if backup_only else CASES).items():
            docker("exec", ident, "createdb", "-h", "/var/run/postgresql", "-U", "postgres", db)
            env = dict(os.environ, PILSNER_TEST_POSTGRES_URL=f"host={sock} user=postgres dbname={db} sslmode=disable")
            result = subprocess.run([binaries[target], "--ignored", "--exact", case],
                                    env=env, text=True, stdout=subprocess.PIPE, check=False, timeout=600)
            if result.returncode or "test result: ok. 1 passed;" not in result.stdout:
                # SQLSTATE and timeout type are useful without exposing SQL or payloads.
                logs = docker("logs", "--tail", "20", ident, required=False).stderr
                logs = "\n".join(line for line in logs.splitlines() if line.startswith(db + " "))
                codes = re.findall(r"^\w+ ([0-9A-Z]{5}) (?:ERROR|FATAL):", logs, re.MULTILINE)
                kinds = re.findall(r"due to (statement timeout|lock timeout)", logs)
                print(f"FAIL: {case}; SQLSTATE={codes}; timeouts={kinds}", flush=True)
                print(result.stdout[-2500:], flush=True)
                failed.append(case)
                continue
            print(f"PASS: {case}", flush=True)
        run_backup(base, sock, ident, binaries["backup"])
        if failed:
            raise RuntimeError(f"Failed isolated tests: {', '.join(failed)}")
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
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--backup-only", action="store_true", help="Run the PostgreSQL restore drill only.")
    args = parser.parse_args()
    check()
    binaries = test_binaries(args.backup_only)
    with tempfile.TemporaryDirectory(prefix="pg-", dir=os.environ["PILSNER_CONTAINER_TMP"]) as temp:
        run(Path(temp), binaries, args.backup_only)
