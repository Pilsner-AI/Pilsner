#!/bin/bash
set -euo pipefail
umask 077

workspace=${1:?expected core, enterprise, managed-host, issuer, or billing}
mode=${2:?expected prepare or check}
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4}
export CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=0
export CARGO_PROFILE_TEST_DEBUG=0
# Keep tempfile-backed tests on the Docker work volume. Docker Desktop's
# container overlay can return stale directory metadata after an atomic rename.
export TMPDIR=${PILSNER_CI_TMPDIR:-"$PWD/.tmp"}
mkdir -p "$TMPDIR"

workspace_flags=()
case "$workspace" in
  core) directory=.; features=(); workspace_flags=(--workspace) ;;
  enterprise) directory=enterprise; features=(--features managed-hooks) ;;
  managed-host) directory=enterprise-host; features=() ;;
  issuer|billing) directory="commercial/$workspace"; features=() ;;
  *) echo "unknown Rust workspace: $workspace" >&2; exit 64 ;;
esac
manifest="$directory/Cargo.toml"
case "$mode" in
  prepare)
    if [[ "$workspace" == core || "$workspace" == managed-host ]]; then
        cp -a /source/{Cargo.toml,Cargo.lock,LICENSE,LICENSE-APACHE,NOTICE,rust-toolchain.toml,crates} .
    fi
    if [[ "$workspace" != core ]]; then cp -a /source/enterprise .; fi
    case "$workspace" in
      core)
        cp -a /source/tests .
        mkdir -p tools
        cp -a /source/tools/mobile-push-adapter tools/
        cargo +1.100.1 fetch --locked --manifest-path tools/mobile-push-adapter/Cargo.toml
        mkdir -p apps/workspace/scripts/test-support
        cp /source/apps/workspace/scripts/test-support/options-provider.py apps/workspace/scripts/test-support/
        ;;
      managed-host) cp -a /source/enterprise-host . ;;
      issuer|billing)
        mkdir -p commercial
        cp -a "/source/commercial/$workspace" commercial/
        if [[ "$workspace" == billing ]]; then
            cp -a /source/commercial/{site,issuer} commercial/
            mkdir -p scripts
            cp /source/scripts/fulfillment_worker.py scripts/
            cargo +1.100.1 fetch --manifest-path commercial/issuer/Cargo.toml --locked
        fi
        ;;
    esac
    cargo +1.100.1 fetch --manifest-path "$manifest" --locked
    ;;
  check)
    export CARGO_NET_OFFLINE=true
    cargo +1.100.1 fmt --manifest-path "$manifest" --all --check
    cargo +1.100.1 clippy --manifest-path "$manifest" --locked --all-targets "${workspace_flags[@]}" "${features[@]}" -- -D warnings
    cargo +1.100.1 test --manifest-path "$manifest" --locked "${workspace_flags[@]}" "${features[@]}"
    if [[ "$workspace" == billing ]]; then
        issuer_target="${CARGO_TARGET_DIR:-$PWD/target}/issuer-fixture"
        cargo +1.100.1 build --manifest-path commercial/issuer/Cargo.toml --locked \
            --target-dir "$issuer_target" --bin pilsner-issuer
        PILSNER_TEST_ISSUER_BINARY="$issuer_target/debug/pilsner-issuer" \
            cargo +1.100.1 test --manifest-path "$manifest" --locked --test fulfillment -- \
            --ignored
    fi
    if [[ "$workspace" == core ]]; then
        adapter=tools/mobile-push-adapter/Cargo.toml
        cargo +1.100.1 fmt --manifest-path "$adapter" --check
        cargo +1.100.1 clippy --manifest-path "$adapter" --locked --all-targets -- -D warnings
        cargo +1.100.1 test --manifest-path "$adapter" --locked
        cargo +1.100.1 build --manifest-path "$adapter" --locked
        cargo +1.100.1 build --locked -p pilsner-cli -p pilsner-terminal-worker -p pilsner-relay \
            -p pilsner-mcp -p pilsner-automation -p pilsner-hub -p pilsner-hub-connector
        python3 tests/host_journey.py target/debug/pilsner
        python3 -B tests/mobile_push_adapter_journey.py "$PWD/target/debug/pilsner" \
            "${CARGO_TARGET_DIR:-$PWD/tools/mobile-push-adapter/target}/debug/pilsner-mobile-push-adapter"
        python3 -B tests/mobile_push_fcm_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mobile_push_apns_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/hub_project_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/hub_sequence_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/hub_sequence_journey.py "$PWD/target/debug/pilsner" --finish-execution-mcp
        python3 -B tests/hub_execution_mcp_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/hub_export_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/hub_help_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/hub_login_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/hub_connection_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/hub_init_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/hub_authored_trigger_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/hub_trigger_native_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/hub_onboarding_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/hub_run_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/daemon_status_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/daemon_config_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/daemon_password_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/experiment_concurrency.py "$PWD/target/debug/pilsner"
        PILSNER_OFFLINE=1 python3 -B tests/swarm_contention_journey.py "$PWD/target/debug/pilsner"
        PILSNER_OFFLINE=1 python3 -B tests/scheduled_experiment_journey.py "$PWD/target/debug/pilsner"
        PILSNER_OFFLINE=1 python3 -B tests/scheduled_swarm_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/agent_delete_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/upload_retention_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/hooks_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/daemon_reload_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/daemon_lifecycle_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/onboard_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/onboard_voice_hostnames_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/onboard_tools_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/onboard_acp_provider_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/onboard_relay_settings_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/onboard_no_mcp_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/daemon_force_stop_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/workspace_setup_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/prompt_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/wait_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/send_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/stream_burst_journey.py "$PWD/target/debug/pilsner" --checkpoint-diagnostics
        python3 -B tests/agent_attach_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/workspace_annotations.py "$PWD/target/debug/pilsner"
        python3 -B tests/explorer_entries_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/file_download_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/file_transfer_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/file_watch_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/checkout_history_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/checkout_stash_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/checkout_branch_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/checkout_merge_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/checkout_discard_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/checkout_remote_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/forge_read_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/forge_merge_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/forge_create_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_workspace_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_provider_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_scripts_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/script_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_activity_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_schedules_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/schedule_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_terminal_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_create_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_delegation_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_actions_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_workspace_actions_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_heartbeats_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/heartbeat_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_permissions_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/permit_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/provider_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/acp_owner_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/acp_bundled_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/acp_models_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/claude_permissions_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/muse_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/muse_images_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/opencode_variant_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/agent_mode_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/agent_list_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/agent_inspect_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/agent_open_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/project_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/worktree_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/worktree_force_archive_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/workspace_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/agent_lifecycle_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/agent_reload_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/agent_run_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/agent_run_isolation_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/agent_run_schema_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/agent_run_env_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/agent_reload_history_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/agent_import_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/agent_import_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/opencode_import_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/agent_update_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/agent_logs_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/provider_logs_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/usage_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/terminal_cli_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_hosts_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_paired_activity_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_paired_send_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_watches_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_voice_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/dictation_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/live_voice_journey.py "$PWD/target/debug/pilsner"
        python3 -B tests/mcp_notify_journey.py "$PWD/target/debug/pilsner"
        python3 tests/backup_journey.py target/debug/pilsner
        python3 tests/crash_journey.py "$PWD/target/debug/pilsner"
        python3 tests/service_journey.py "$PWD/target/debug/pilsner"
        python3 tests/rewind_journey.py target/debug/pilsner
        python3 tests/pairing.py target/debug/pilsner
        python3 -B tests/host_connection_rotation_journey.py "$PWD/target/debug/pilsner"
        python3 tests/ssh_journey.py target/debug/pilsner
        python3 tests/tunnel_journey.py target/debug/pilsner
    fi
    ;;
  *) echo "unknown Rust phase: $mode" >&2; exit 64 ;;
esac
