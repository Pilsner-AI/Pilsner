#!/usr/bin/env python3
"""Qualify one exported tree offline with all Cargo output outside the tree."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
JOURNEYS = (
    "host_journey", "hub_project_journey", "hub_sequence_journey", "hub_export_journey", "hub_login_journey",
    "hub_connection_journey", "hub_status_journey", "hub_permissions_journey", "hub_help_journey",
    "hub_enrollment_journey", "hub_workspace_grant_journey", "hub_init_journey", "hub_run_journey",
    "hub_onboarding_journey", "hub_execution_mcp_journey", "hub_trigger_outputs_journey",
    "hub_experiment_journey", "hub_swarm_schedule_journey",
    "hub_trigger_outputs_journey --steering", "hub_trigger_outputs_journey --steering-recovery",
    "hub_trigger_outputs_journey --options", "hub_trigger_outputs_journey --named-target",
    "hub_trigger_outputs_journey --implicit-replies",
    "hub_trigger_outputs_journey --mapped-steering",
    "hub_trigger_outputs_journey --worktree",
    "hub_trigger_outputs_journey --checkout-branch", "hub_trigger_outputs_journey --checkout-pr",
    "hub_trigger_native_journey", "hub_authored_trigger_journey",
    "hub_sequence_journey --finish-execution-mcp",
    "daemon_status_cli_journey", "daemon_config_cli_journey", "daemon_settings_journey",
    "host_logging_journey", "host_deployment_journey",
    "project_checkout_journey",
    "daemon_catalog_race_journey", "event_subscription_journey", "project_events_journey",
    "project_retirement_journey",
    "daemon_password_journey", "password_management_journey", "editor_bridge_journey", "hooks_cli_journey",
    "creation_journey", "creation_disconnect_journey",
    "pairing_offer_journey", "host_connection_rotation_journey",
    "paired_route_wire_journey", "background_visibility_journey",
    "paired_experiment_journey", "paired_experiment_journey --cross-host",
    "paired_experiment_journey --paired-agents", "swarm_dispatch_journey",
    "swarm_reviewer_evidence_journey",
    "agent_skills_journey",
    "agent_delete_journey", "agent_resume_journey", "provider_children_journey",
    "upload_retention_journey",
    "daemon_reload_cli_journey", "daemon_lifecycle_cli_journey", "workspace_setup_cli_journey",
    "onboard_cli_journey", "onboard_voice_hostnames_cli_journey", "onboard_tools_journey",
    "onboard_acp_provider_journey", "onboard_relay_settings_journey",
    "daemon_force_stop_journey",
    "onboard_no_mcp_cli_journey",
    "workspace_annotations", "mcp_workspace_journey",
    "explorer_entries_journey",
    "file_download_journey",
    "file_transfer_journey",
    "file_watch_journey",
    "checkout_history_journey",
    "checkout_stash_journey",
    "checkout_branch_journey",
    "checkout_merge_journey",
    "checkout_discard_journey",
    "checkout_remote_journey", "legacy_worktrees_journey",
    "legacy_pr_worktree_journey", "background_work_journey", "workspace_heartbeat_journey",
    "workspace_waiting_journey", "script_tunnel_journey",
    "reasoning_projection_journey",
    "provider_visibility_journey",
    "mode_icons_journey",
    "timeline_notifications_journey", "structured_timeline_journey",
    "terminal_reflow_journey",
    "provider_jobs_journey", "provider_tool_catalog_state_journey",
    "daemon_shutdown_journey", "daemon_restart_journey", "close_items_journey",
    "terminal_drain_recovery_journey", "terminal_service_drain_journey",
    "tunnel_exposure_journey",
    "forge_read_journey",
    "forge_merge_journey",
    "forge_create_journey",
    "mcp_scripts_journey", "script_cli_journey", "mcp_provider_journey", "mcp_activity_journey",
    "mcp_schedules_journey", "mcp_terminal_journey", "prompt_journey",
    "wait_cli_journey", "send_cli_journey", "agent_attach_cli_journey",
    "stream_burst_journey",
    "mcp_create_journey", "mcp_delegation_journey",
    "mcp_actions_journey", "mcp_workspace_actions_journey",
    "mcp_heartbeats_journey", "mcp_permissions_journey", "mcp_hosts_journey",
    "mcp_paired_activity_journey", "mcp_paired_send_journey",
    "permit_cli_journey", "provider_cli_journey", "opencode_variant_journey",
    "acp_owner_journey",
    "acp_bundled_journey",
    "acp_models_journey",
    "claude_permissions_journey", "muse_journey",
    "muse_images_journey",
    "agent_mode_cli_journey", "usage_cli_journey", "terminal_cli_journey",
    "agent_list_cli_journey", "project_cli_journey",
    "project_clone_journey",
    "project_suggestions_journey", "project_suggestions_claude_journey",
    "agent_inspect_cli_journey",
    "agent_open_cli_journey",
    "worktree_cli_journey", "worktree_force_archive_journey",
    "workspace_cli_journey", "agent_lifecycle_cli_journey",
    "agent_reload_cli_journey", "agent_reload_history_journey",
    "agent_import_cli_journey", "agent_import_journey",
    "opencode_import_journey",
    "agent_run_cli_journey", "agent_run_isolation_journey",
    "agent_run_schema_journey",
    "agent_run_env_journey",
    "agent_update_cli_journey", "agent_logs_cli_journey",
    "provider_logs_cli_journey",
    "mcp_watches_journey", "mcp_voice_journey", "mcp_notify_journey", "dictation_journey",
    "live_voice_journey", "schedule_wire_journey", "schedule_cli_journey", "heartbeat_cli_journey",
    "crash_journey", "home_recovery_journey", "index_journey", "rewind_journey", "rewind_epoch_journey",
    "backup_journey", "service_journey", "ssh_journey", "tailscale_cli_journey", "pairing", "tunnel_journey",
)


def verify_files(manifest):
    expected = []
    for path in ROOT.rglob("*"):
        if path.is_symlink() or not (path.is_file() or path.is_dir()):
            raise SystemExit(f"Unexpected file type: {path.relative_to(ROOT)}")
        if path.is_file() and path != ROOT / "SOURCE.sha256":
            expected.append(path.relative_to(ROOT).as_posix())
    lines = []
    for relative in sorted(expected):
        digest = hashlib.sha256((ROOT / relative).read_bytes()).hexdigest()
        lines.append(f"{digest}  {relative}\n")
    if "".join(lines) != manifest or (ROOT / "SOURCE.sha256").read_text() != manifest:
        raise SystemExit("Export file set or contents differ from SOURCE.sha256")
    print(f"PASS: {len(lines)} source checksums and exact file set", flush=True)


def main():
    # Never expose disposable credentials to other users of the build host.
    os.umask(0o077)
    if any((ROOT / name).exists() for name in (".git", "enterprise", "enterprise-host", "commercial")):
        raise SystemExit("Expected an independent public source export")
    target = os.environ.get("CARGO_TARGET_DIR", "")
    if not Path(target).is_absolute() or Path(target).resolve().is_relative_to(ROOT):
        raise SystemExit("Use an absolute CARGO_TARGET_DIR outside the exported tree")
    manifest = (ROOT / "SOURCE.sha256").read_text()
    verify_files(manifest)
    flags = ["--locked", "--offline"]
    graph = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version=1", "--no-deps", *flags], cwd=ROOT
    ))
    if not graph["packages"] or any(
        not Path(package["manifest_path"]).resolve().is_relative_to(ROOT)
        for package in graph["packages"]
    ):
        raise SystemExit("Workspace manifest outside the export")
    print(f"PASS: {len(graph['packages'])} independent manifests", flush=True)
    for action in ("build", "test"):
        subprocess.run(["cargo", action, "--workspace", *flags], cwd=ROOT, check=True)
    binary = Path(target) / "debug/pilsner"
    for journey in JOURNEYS:
        print(f"Running {journey}", flush=True)
        script, *args = journey.split()
        subprocess.run([sys.executable, "-B", ROOT / "tests" / f"{script}.py", binary, *args],
                       cwd=ROOT, check=True, timeout=240)
    verify_files(manifest)
    print(f"PASS: {len(JOURNEYS)} offline public source journeys", flush=True)


if __name__ == "__main__":
    main()
