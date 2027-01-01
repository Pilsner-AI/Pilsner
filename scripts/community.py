#!/usr/bin/env python3
"""Export an immutable, independently buildable public Pilsner snapshot, without history."""
from argparse import ArgumentParser
import hashlib
from pathlib import Path
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[1]
ALLOW = [
    "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".node-version", ".gitignore",
    "README.md", "LICENSE", "LICENSE-APACHE", "NOTICE", "CHANGELOG.md", "CHANGELOG.zh-CN.md",
    "docs/images", "docs/enterprise-setup.md", "docs/imports.md", "docs/roam.md", "docs/swarms.md", "docs/research.md",
    "crates", "apps/workspace", "apps/mobile", "apps/desktop", "tools/mobile-push-adapter",
    "tests/workspace_folder_journey.py", "tests/mobile_push_adapter_journey.py",
    "tests/mobile_push_fcm_journey.py",
    "tests/host_journey.py", "tests/index_journey.py", "tests/ssh_journey.py",
    "tests/tailscale_cli_journey.py",
    "tests/frame_transport.mjs", "tests/frozen_host.py",
    "tests/background_visibility_journey.py",
    "tests/event_subscription_journey.py", "tests/event_subscription_codec.mjs",
    "tests/project_events_journey.py", "tests/project_events_codec.mjs",
    "tests/project_retirement_journey.py",
    "tests/project_checkout_journey.py", "tests/project_checkout_codec.mjs",
    "tests/reasoning_projection_journey.py", "tests/reasoning_projection_codec.mjs",
    "tests/provider_visibility_journey.py", "tests/provider_visibility_codec.mjs",
    "tests/mode_icons_journey.py", "tests/mode_icons_codec.mjs",
    "tests/timeline_notifications_journey.py", "tests/timeline_notifications_codec.mjs",
    "tests/structured_timeline_journey.py", "tests/structured_timeline_codec.mjs",
    "tests/wire_residual_journey.py", "tests/wire_residual_codec.mjs",
    "tests/workspace_setup_residual_codec.mjs",
    "tests/terminal_reflow_journey.py", "tests/terminal_reflow_codec.mjs",
    "tests/workspace_waiting_journey.py", "tests/workspace_waiting_codec.mjs", "tests/pinned_clients.mjs",
    "tests/hub_project_journey.py", "tests/hub_sequence_journey.py", "tests/hub_export_journey.py",
    "tests/hub_experiment_journey.py", "tests/hub_swarm_schedule_journey.py", "tests/hub_outcome_fixture.py",
    "tests/hub_execution_mcp_journey.py", "tests/hub_trigger_outputs_journey.py", "tests/hub_claude_journey.py",
    "tests/hub_trigger_native_journey.py", "tests/hub_authored_trigger_journey.py",
    "tests/hub_schema_reference.mjs",
    "tests/hub_login_journey.py", "tests/hub_help_journey.py",
    "tests/hub_connection_journey.py", "tests/hub_status_journey.py",
    "tests/hub_permissions_journey.py", "tests/hub_enrollment_journey.py",
    "tests/hub_workspace_grant_journey.py",
    "tests/hub_init_journey.py", "tests/hub_run_journey.py",
    "tests/hub_onboarding_journey.py",
    "tests/daemon_status_cli_journey.py",
    "tests/host_logging_journey.py",
    "tests/host_deployment_journey.py",
    "tests/daemon_update_journey.py", "tests/daemon_update_codec.mjs",
    "tests/daemon_config_cli_journey.py",
    "tests/daemon_settings_journey.py", "tests/daemon_catalog_race_journey.py",
    "tests/daemon_password_journey.py", "tests/password_management_journey.py",
    "tests/editor_bridge_journey.py",
    "tests/creation_journey.py", "tests/creation_disconnect_journey.py",
    "tests/pairing_offer_journey.py", "tests/paired_route_wire_journey.py", "tests/host_route_codec.mjs",
    "tests/paired_experiment_journey.py", "tests/paired_agent_journey.py",
    "tests/swarm_dispatch_journey.py", "tests/swarm_reviewer_evidence_journey.py",
    "tests/scheduled_swarm_journey.py",
    "tests/agent_skills_journey.py",
    "tests/agent_delete_journey.py", "tests/agent_resume_journey.py",
    "tests/agent_resume_codec.mjs", "tests/wire_remaining_codec.mjs",
    "tests/provider_children_journey.py", "tests/provider_children_fixture.py",
    "tests/upload_retention_journey.py",
    "tests/hooks_cli_journey.py",
    "tests/daemon_reload_cli_journey.py",
    "tests/daemon_lifecycle_cli_journey.py",
    "tests/onboard_cli_journey.py", "tests/onboard_voice_hostnames_cli_journey.py", "tests/onboard_tools_journey.py",
    "tests/onboard_acp_provider_journey.py", "tests/onboard_relay_settings_journey.py",
    "tests/daemon_force_stop_journey.py",
    "tests/onboard_no_mcp_cli_journey.py",
    "tests/workspace_setup_cli_journey.py",
    "tests/cli_deadlines.py",
    "tests/backup_journey.py", "tests/community_check.py",
    "tests/host_upgrade.py",
    "tests/prompt_journey.py", "tests/prompt_provider.py",
    "tests/wait_cli_journey.py", "tests/send_cli_journey.py", "tests/agent_attach_cli_journey.py",
    "tests/stream_burst_journey.py",
    "tests/workspace_annotations.py", "tests/mcp_fixture.py",
    "tests/explorer_entries_journey.py",
    "tests/file_download_journey.py",
    "tests/file_transfer_journey.py",
    "tests/file_watch_journey.py",
    "tests/checkout_history_journey.py",
    "tests/checkout_stash_journey.py",
    "tests/checkout_branch_journey.py",
    "tests/checkout_merge_journey.py",
    "tests/checkout_discard_journey.py",
    "tests/checkout_remote_journey.py", "tests/legacy_worktrees_journey.py",
    "tests/legacy_pr_worktree_journey.py", "tests/background_work_journey.py",
    "tests/provider_jobs_journey.py", "tests/provider_jobs_peer.py",
    "tests/provider_tool_catalog_state_journey.py",
    "tests/daemon_shutdown_journey.py", "tests/daemon_restart_journey.py",
    "tests/terminal_drain_recovery_journey.py", "tests/terminal_service_drain_journey.py",
    "tests/close_items_journey.py",
    "tests/workspace_heartbeat_journey.py", "tests/script_tunnel_journey.py",
    "tests/tunnel_exposure_journey.py",
    "tests/forge_read_journey.py",
    "tests/forge_merge_journey.py",
    "tests/forge_create_journey.py",
    "tests/mcp_workspace_journey.py", "tests/mcp_provider_journey.py", "tests/mcp_scripts_journey.py",
    "tests/mcp_activity_journey.py", "tests/mcp_schedules_journey.py", "tests/mcp_terminal_journey.py",
    "tests/mcp_create_journey.py", "tests/mcp_delegation_journey.py",
    "tests/mcp_actions_journey.py", "tests/mcp_workspace_actions_journey.py",
    "tests/mcp_heartbeats_journey.py", "tests/mcp_permissions_journey.py", "tests/mcp_hosts_journey.py",
    "tests/mcp_paired_activity_journey.py", "tests/mcp_paired_send_journey.py",
    "tests/mcp_watches_journey.py", "tests/mcp_voice_journey.py", "tests/mcp_notify_journey.py",
    "tests/dictation_journey.py", "tests/live_voice_journey.py",
    "tests/home_recovery_journey.py", "tests/home_recovery_wire.mjs", "tests/schedule_wire_journey.py",
    "tests/schedule_cli_journey.py", "tests/heartbeat_cli_journey.py",
    "tests/permit_cli_journey.py", "tests/provider_cli_journey.py",
    "tests/acp_owner_journey.py",
    "tests/acp_bundled_journey.py",
    "tests/acp_models_journey.py",
    "tests/claude_permissions_journey.py", "tests/muse_journey.py",
    "tests/wire_permission_resolution_codec.mjs",
    "tests/muse_images_journey.py",
    "tests/opencode_variant_journey.py", "tests/agent_mode_cli_journey.py",
    "tests/agent_list_cli_journey.py", "tests/project_cli_journey.py",
    "tests/project_clone_journey.py",
    "tests/project_suggestions_journey.py", "tests/project_suggestions_claude_journey.py",
    "tests/agent_inspect_cli_journey.py",
    "tests/agent_open_cli_journey.py",
    "tests/worktree_cli_journey.py",
    "tests/worktree_force_archive_journey.py",
    "tests/workspace_cli_journey.py", "tests/agent_lifecycle_cli_journey.py",
    "tests/agent_reload_cli_journey.py", "tests/agent_reload_history_journey.py",
    "tests/agent_import_cli_journey.py", "tests/agent_import_journey.py",
    "tests/opencode_import_journey.py",
    "tests/codex_loopback_model.py", "tests/codex_loopback_journey.py",
    "tests/claude_loopback_model.py", "tests/claude_loopback_inspect.js", "tests/claude_rewind_lost_reply.py",
    "tests/claude_child_scope_probe.py", "tests/claude_loopback_workflow_row.js",
    "tests/agent_run_cli_journey.py",
    "tests/agent_run_isolation_journey.py",
    "tests/agent_run_schema_journey.py",
    "tests/agent_run_env_journey.py",
    "tests/agent_update_cli_journey.py", "tests/agent_logs_cli_journey.py",
    "tests/provider_logs_cli_journey.py",
    "tests/usage_cli_journey.py", "tests/terminal_cli_journey.py",
    "tests/crash_journey.py", "tests/crash_provider.py", "docs/client-connection.md",
    "tests/service_journey.py", "tests/service_fixture.py", "tests/script_cli_journey.py",
    "tests/rewind_journey.py", "tests/rewind_provider.py", "docs/codex-rollback.md",
    "tests/rewind_epoch_journey.py", "tests/rewind_epoch_codec.mjs",
    "docs/provider-usage.md", "docs/provider-snapshots.md", "docs/provider-updates.md",
    "docs/acp-discovery.md", "docs/provider-thinking.md", "docs/provider-commands.md",
    "tests/pairing.py", "tests/host_connection_rotation_journey.py",
    "tests/tunnel_journey.py", "docs/upstream.md", "docs/recovery.md",
    "docs/architecture.md", "docs/protocol.md", "docs/security.md", "docs/cli.md",
    "docs/data-model.md", "docs/licensing.md", "docs/mobile-push-adapter.md",
    "docs/signed-updates.md", "sdk/typescript",
    "docs/client-engine.md", "docs/git-bridge.md", "docs/workspace-config.md", "docs/drafts.md",
    "docs/terminal-scripts.md", "docs/hub-events.md", "docs/hub-scheduling.md", "docs/hub-filters.md",
    "deploy/community",
    "benchmarks/host_soak_provider.py",
    "benchmarks/terminal_load.py", "benchmarks/terminal_browser.py",
    "benchmarks/terminal_browser.mjs", "benchmarks/terminal_stream_provider.py",
    "benchmarks/terminal_raw.py", "benchmarks/xvfb_pixel.rs",
    "tests/sdk_config_journey.py", "tests/sdk_agents_journey.py", "tests/sdk_background_journey.py",
    "tests/sdk_hosts_journey.py", "tests/sdk_projects_journey.py", "tests/sdk_providers_journey.py",
    "tests/sdk_paired_send_journey.py",
    "tests/sdk_terminals_journey.py", "tests/sdk_tool_policy_journey.py", "tests/sdk_acp_policy_journey.py",
]
FORBIDDEN = {"enterprise", "commercial", "enterprise-host", ".github", ".git", ".env", "node_modules"}

def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)

def main():
    parser = ArgumentParser()
    parser.add_argument("output", type=Path)
    parser.add_argument("--ref", default="HEAD")
    args=parser.parse_args()
    revision = git("rev-parse","--verify",args.ref+"^{commit}").decode().strip()
    out = args.output.absolute()
    if out.exists() or out.is_symlink(): raise SystemExit("choose a fresh export directory")
    out.parent.mkdir(parents=True, exist_ok=True)
    files=git("ls-tree","-rz","--name-only",revision,"--",*ALLOW).decode().split("\0")
    selected=[p for p in files if p]
    required={"Cargo.lock","Cargo.toml","LICENSE","LICENSE-APACHE","NOTICE","README.md","apps/workspace/package-lock.json"}
    if missing:=required-set(selected): raise SystemExit(f"incomplete source selection: {missing}")
    if any(set(Path(p).parts)&FORBIDDEN or Path(p).suffix in {".pem",".p12",".key",".sqlite",".db"} for p in selected):
        raise SystemExit("unexpected private path in export")
    with tempfile.TemporaryDirectory(dir=out.parent) as scratch:
        stage=Path(scratch)/"community"
        stage.mkdir()
        archive=Path(scratch)/"source.tar"
        with archive.open("wb") as stream:
            subprocess.run(["git","archive",revision,"--",*[p for p in ALLOW if any(f == p or f.startswith(p+"/") for f in selected)]], cwd=ROOT,check=True,stdout=stream)
        with tarfile.open(archive) as stream:
            for item in stream:
                if not (item.isfile() or item.isdir()) or Path(item.name).is_absolute() or ".." in Path(item.name).parts:
                    raise SystemExit(f"unexpected archive entry: {item.name}")
            stream.extractall(stage,filter="data")
        actual={str(p.relative_to(stage)) for p in stage.rglob("*") if p.is_file()}
        if actual!=set(selected): raise SystemExit("archive and reviewed paths differ")
        checksums=[hashlib.sha256((stage/f).read_bytes()).hexdigest()+"  "+f for f in sorted(selected)]
        (stage/"SOURCE.sha256").write_text("\n".join(checksums)+"\n")
        stage.rename(out)
        print(f"Pilsner {revision}: {len(selected)} files at {out}")

if __name__=="__main__":
    main()
