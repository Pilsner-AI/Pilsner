#!/bin/bash
set -euo pipefail
mode=${1:?expected prepare or check}
export EXPO_NO_TELEMETRY=1 EXPO_OFFLINE=1 ELECTRON_SKIP_BINARY_DOWNLOAD=1
export CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0
export CARGO_TARGET_DIR=/work/target

case "$mode" in
  prepare)
    mkdir -p /work/apps
    cp -a /source/apps/workspace /work/apps/
    # Retry transient registry fetches without rerunning installation scripts.
    npm --prefix apps/workspace ci --no-audit --no-fund \
        --fetch-retries=4 --fetch-retry-mintimeout=2000 --fetch-retry-maxtimeout=15000 --fetch-timeout=120000
    if [[ "$CHECK_WEB" == true ]]; then
        cp -a /source/apps/desktop /work/apps/
        cp -a /source/{Cargo.toml,Cargo.lock,LICENSE,LICENSE-APACHE,NOTICE,crates,tests} /work/
        cargo +1.100.1 fetch --locked
    fi
    if [[ "${CHECK_ENTERPRISE_WEB:-false}" == true || "$CHECK_BILLING_WEB" == true ]]; then
        cp -a /source/enterprise .
    fi
    if [[ "${CHECK_ENTERPRISE_WEB:-false}" == true ]]; then
        cargo +1.100.1 fetch --locked --manifest-path enterprise/Cargo.toml
    fi
    if [[ "$CHECK_BILLING_WEB" == true ]]; then
        mkdir -p commercial
        cp -a /source/commercial/{billing,site} commercial/
        cp /source/CHANGELOG{,.zh-CN}.md .
        cargo +1.100.1 fetch --locked --manifest-path commercial/billing/Cargo.toml
    fi
    ;;
  check)
    export CARGO_NET_OFFLINE=true
    node /source/apps/workspace/scripts/bundle-release-notes.mjs --check
    if [[ "$CHECK_WEB" == true ]]; then
        node apps/workspace/scripts/check-matcher-compat.mjs
        node crates/daemon/src/wire/daemon_settings/generate-acp-catalog.mjs --check
        node apps/workspace/scripts/acp-versions.mjs
        node --test apps/workspace/scripts/acp-versions.test.mjs
        node apps/workspace/packages/app/scripts/generate-katex-styles.mjs --check
        node apps/workspace/packages/app/src/components/markdown/fence/mermaid/build-runtime.mjs --check
        # The test worker and package self-imports resolve the compiled protocol exports.
        npm --prefix apps/workspace run build:protocol
        npm --prefix apps/workspace test --workspace=@getpaseo/protocol
        npm --prefix apps/workspace run build:relay
        npm --prefix apps/workspace run typecheck --workspace=@getpaseo/relay
        RUN_LIVE_RELAY_E2E=0 FORCE_RELAY_E2E=1 \
            npm --prefix apps/workspace test --workspace=@getpaseo/relay -- --maxWorkers=2
        npm --prefix apps/workspace run build:web
        npm --prefix apps/workspace test --workspace=@getpaseo/client -- --maxWorkers=2
        npm --prefix apps/workspace run typecheck --workspace=@getpaseo/app
        node apps/workspace/scripts/check-web-export-size.mjs apps/workspace/packages/app/dist
        test -s apps/workspace/packages/app/dist/index.html
        test -s apps/workspace/packages/app/dist/pilsner-engine.wasm
        (
            cd apps/workspace/packages/app
            PILSNER_TEST_WORKSPACE_WASM="$PWD/dist/pilsner-engine.wasm" \
                node ../../node_modules/vitest/vitest.mjs run --project unit --maxWorkers=2 \
                    src/stores/draft-store src/components/markdown/streaming.test.ts \
                    src/components/markdown/streaming-rust.test.ts \
                    src/devices/paired-host-join-scanner.test.tsx src/devices/pilsner-pairing-invitation.test.ts \
                    src/devices/native-relay-access.test.tsx \
                    src/hosts/add-host/internal/direct-connection.test.ts src/components/direct-connection-host.test.ts \
                    src/timeline/session-stream-reducers.test.ts src/timeline/viewed-timeline-sync.test.ts \
                    src/screens/settings/daemon-lifecycle.test.ts
            PILSNER_BROWSER_PATH=/usr/bin/chromium \
                node ../../node_modules/vitest/vitest.mjs run --project browser --maxWorkers=1 \
                    src/components/experiments-review.browser.test.tsx \
                    src/components/swarm-dag-editor.browser.test.tsx \
                    src/components/swarm-node-controls.browser.test.tsx \
                    src/components/swarm-panel.browser.test.tsx \
                    src/components/swarm-hub-measurement.browser.test.tsx \
                    src/devices/paired-agent-reader.browser.test.tsx \
                    src/terminal/runtime/terminal-emulator-runtime.browser.test.ts \
                    src/terminal/runtime/terminal-resize-repro.browser.test.ts
        )
        npm --prefix apps/workspace run build:desktop-main
        node --test apps/desktop/scripts/test-stdio-bridge.cjs apps/desktop/scripts/test-renderer.cjs \
            apps/desktop/scripts/test-browser-passkeys.cjs apps/desktop/scripts/direct-notary.test.cjs
        node apps/desktop/scripts/test-engine.cjs apps/desktop/resources/pilsner-client-engine.node \
            apps/workspace/packages/app/dist/pilsner-engine.wasm
        node apps/workspace/scripts/smoke-web.mjs
        cargo +1.100.1 build --locked --offline -p pilsner-cli -p pilsner-terminal-worker -p pilsner-relay -p pilsner-automation -p pilsner-mcp -p pilsner-hub
        PILSNER_PLAYWRIGHT_MODULE=/work/apps/workspace/node_modules/playwright \
            node crates/hub/tests/events-browser.mjs "$CARGO_TARGET_DIR/debug/pilsner-hub" /usr/bin/chromium
        PILSNER_PLAYWRIGHT_MODULE=/work/apps/workspace/node_modules/playwright \
            node crates/hub/tests/reply-browser.mjs "$CARGO_TARGET_DIR/debug/pilsner-hub" /usr/bin/chromium
        PILSNER_PLAYWRIGHT_MODULE=/work/apps/workspace/node_modules/playwright \
            node crates/hub/tests/trigger-agent-browser.mjs "$CARGO_TARGET_DIR/debug/pilsner-hub" /usr/bin/chromium
        TMPDIR=/tmp python3 -B tests/mcp_voice_journey.py "$CARGO_TARGET_DIR/debug/pilsner" --voice-codec apps/workspace/packages/protocol/dist/messages.js
        TMPDIR=/tmp python3 -B tests/dictation_journey.py "$CARGO_TARGET_DIR/debug/pilsner" --voice-codec apps/workspace/packages/protocol/dist/messages.js
        TMPDIR=/tmp python3 -B tests/live_voice_journey.py "$CARGO_TARGET_DIR/debug/pilsner" --voice-codec apps/workspace/packages/protocol/dist/messages.js
        TMPDIR=/tmp python3 -B tests/home_recovery_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp python3 -B tests/sdk_config_journey.py "$CARGO_TARGET_DIR/debug/pilsner" apps/workspace/packages/client/dist/index.js
        TMPDIR=/tmp python3 -B tests/sdk_agents_journey.py "$CARGO_TARGET_DIR/debug/pilsner" apps/workspace/packages/client/dist/index.js
        TMPDIR=/tmp python3 -B tests/sdk_background_journey.py "$CARGO_TARGET_DIR/debug/pilsner" apps/workspace/packages/client/dist/index.js
        TMPDIR=/tmp python3 -B tests/sdk_hosts_journey.py "$CARGO_TARGET_DIR/debug/pilsner" apps/workspace/packages/client/dist/index.js
        TMPDIR=/tmp python3 -B tests/sdk_paired_send_journey.py "$CARGO_TARGET_DIR/debug/pilsner" apps/workspace/packages/client/dist/index.js
        TMPDIR=/tmp python3 -B tests/paired_route_wire_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp python3 -B tests/sdk_projects_journey.py "$CARGO_TARGET_DIR/debug/pilsner" apps/workspace/packages/client/dist/index.js
        TMPDIR=/tmp python3 -B tests/sdk_providers_journey.py "$CARGO_TARGET_DIR/debug/pilsner" apps/workspace/packages/client/dist/index.js
        TMPDIR=/tmp python3 -B tests/sdk_terminals_journey.py "$CARGO_TARGET_DIR/debug/pilsner" apps/workspace/packages/client/dist/index.js
        TMPDIR=/tmp python3 -B tests/sdk_tool_policy_journey.py "$CARGO_TARGET_DIR/debug/pilsner" apps/workspace/packages/client/dist/index.js
        TMPDIR=/tmp python3 -B tests/sdk_acp_policy_journey.py "$CARGO_TARGET_DIR/debug/pilsner" apps/workspace/packages/client/dist/index.js
        TMPDIR=/tmp python3 -B tests/project_clone_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp python3 -B tests/project_suggestions_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp python3 -B tests/project_suggestions_claude_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp python3 -B tests/schedule_wire_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-host.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-paired-hosts.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-permission-actions.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-timeline-limit.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-provider-children.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-background-work.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-provider-jobs.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-close-items.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-streaming-markdown.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-acp-markdown.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-daemon-restart.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-queue.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-rewind.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-agent-config.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-agent-archive.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-import-session.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-password-settings.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-daemon-settings.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-pairing-offer.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-hub-registration.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-hub-enrollment.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-hub-workspace-grant.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-agents-skills.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-workspace-archive.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-host.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-provider-options.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-attachments.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-uploads.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-upload-preview.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-finish.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-senders.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-switch.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-freshness.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-labels.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-projects.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-project-config.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-project-icons.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-project-onboarding.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-workspace-attention.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-terminal-activity.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/contract-directory-sync.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-directory-sync.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-projects.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-project-settings.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-project-icons.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-project-onboarding.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-labels.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-fork.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-switch.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-attachments.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp node apps/workspace/scripts/smoke-codex-options.mjs "$CARGO_TARGET_DIR/debug/pilsner"
        TMPDIR=/tmp python3 tests/index_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
    fi
    if [[ "${CHECK_ENTERPRISE_WEB:-false}" == true ]]; then
        cargo +1.100.1 build --locked --offline --manifest-path enterprise/Cargo.toml
        PILSNER_PLAYWRIGHT_MODULE=/work/apps/workspace/node_modules/playwright \
            node enterprise/tests/fleet_console.mjs
        PILSNER_PLAYWRIGHT_MODULE=/work/apps/workspace/node_modules/playwright \
            node enterprise/tests/fleet_console_live.mjs "$CARGO_TARGET_DIR/debug/pilsner-enterprise"
    fi
    if [[ "$CHECK_BILLING_WEB" == true ]]; then
        rustc +1.100.1 --edition 2024 -Dwarnings commercial/site/preview.rs -o /work/pilsner-site
        /work/pilsner-site /work/pilsner-static
        /work/pilsner-site /work/pilsner-production --production
        python3 -B /source/scripts/public_downloads_test.py /work/pilsner-site /work/pilsner-channels
        PILSNER_PLAYWRIGHT_MODULE=/work/apps/workspace/node_modules/playwright PILSNER_BROWSER_PATH=/usr/bin/chromium \
            node commercial/site/downloads-test.cjs /work/pilsner-channels/public
        node commercial/site/analytics-test.cjs /work/pilsner-production/public
        node --test commercial/site/worker/contact.test.mjs
        PILSNER_MINIFLARE_MODULE=/work/apps/workspace/node_modules/miniflare \
            node commercial/site/worker/runtime-test.cjs
        PILSNER_PLAYWRIGHT_MODULE=/work/apps/workspace/node_modules/playwright PILSNER_BROWSER_PATH=/usr/bin/chromium \
            node commercial/site/preview-test.cjs /work/pilsner-static/public
        cargo +1.100.1 build --locked --offline --manifest-path commercial/billing/Cargo.toml
        PILSNER_PLAYWRIGHT_MODULE=/work/apps/workspace/node_modules/playwright PILSNER_BROWSER_PATH=/usr/bin/chromium \
            node commercial/site/browser-test.cjs "$CARGO_TARGET_DIR/debug/pilsner-billing"
    fi
    ;;
  *) echo "unknown web phase: $mode" >&2; exit 64 ;;
esac
