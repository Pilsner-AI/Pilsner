# Compatibility evidence

Run `python3 scripts/parity.py` to validate and summarize the ledger.
Use `--from-upstream DIR` with the four clean checkouts named in the script
to regenerate the inventory. Stable IDs are hashes of subsystem, relative
reference path and capability. Existing entries retain their evidence.
`--release` fails while any required item lacks verification.

The inventory tracks source-level observations rather than an estimated percentage
of product completion. A message, flag, provider page, or browser scenario has
different weight and may reference the same workflow. Third-party plugin surfaces
are out of scope; stock capabilities remain required.

The two `agent.timeline.append` messages are plugin-only: both pinned
`session.ts` handlers require a plugin session and the input schema accepts
only a plugin item. This exclusion does not apply to ordinary timeline reads,
streaming, history or rewinds.

The three bare wire literals `agent`, `workspace` and `screen` occur only as
open targets inside the excluded `plugin.notification` envelope. The
[codec audit](evidence/wire-remaining-188.md) checked both pinned session
unions. Ordinary workspace, agent, notification and navigation flows retain
their own acceptance tests.

The upstream `speech` CLI entry is an empty Commander grouping with no
subcommands or behavior. It is excluded as an empty compatibility shell;
Pilsner's actual voice and dictation surfaces are tracked and tested through
the daemon, MCP and live voice journeys.

At the frozen revision the sole `sidebar-views.spec.ts` scenario calls
`withSidebarViews`. That helper copies, modifies, installs and approves a
directory plugin and tests only views registered by that plugin. It is
excluded as `WEB-31DA2DE69933`. The ordinary sidebar, labels, workspace and
terminal operations remain covered by their own scenarios.

## 2026-12-26 ledger audit

The earlier bulk classifications were reviewed against the 7e7023f7 inventory.
Source matches do not establish cross-version wire behavior. A sibling component
test does not verify a screen. A missing provider account, a different desktop
architecture or an unexecuted mobile scenario is not an exclusion. Restore those
rows and use actual tests before moving them back. Duplicate documentation
indices and translated trigger copies remain excluded. The two previously
unimplemented Hub routes now have direct HTTP and database tests.
The complete ledger is regenerated only from the four pinned repositories.

See [chat and desktop](evidence/chat-desktop-162.md) for the suite-level
results and [Android](evidence/android-20261226.md) for capture locations.
Shared mobile scenarios still need the other applicable native platforms.

## Running contract checks

Use `tests/provider_visibility_journey.py` followed by
`tests/provider_visibility_codec.mjs` for catalog and directory vocabulary.
The older catalog fixture explicitly opts in to custom providers.
Use `tests/mode_icons_journey.py` and `tests/mode_icons_codec.mjs` for
mode list, cache and live catalog projection across the two icon sets.

The reasoning projection journey and codec use the same argument format
as the event checks below. Both frozen projections calculate the expected
entries from captured canonical rows. The paired route fixture separately
checks capability selection for two clients connected to one host.

Run `tests/event_subscription_journey.py` and `tests/project_events_journey.py`
with a disposable CLI binary and an unused JSON capture path for each.
Run each matching `_codec.mjs` with the JS dependency root, 0.20.1 checkout,
0.21.3 checkout and capture. These compare the actual pinned array normalizer
and delivery rules, including implicit project opt-in, against socket captures.
The Rust `project_remove_wire` test changes access after subscription.

Run `tests/muse_journey.py` and `tests/permit_cli_journey.py` against the
Rust CLI, then `node apps/workspace/scripts/smoke-permission-actions.mjs BINARY`
after the web build. These exercise the direct owner lookup, password
refusal, stale requests, two-page answer submission, and redaction outside
the open question. They do not cover all upstream Markdown link, preview
or native input interactions.

Build the public client with `npm --prefix apps/workspace run build:client`.
Run each of `tests/sdk_{agents,background,config,hosts,projects,providers,terminals,tool_policy,acp_policy}_journey.py`
with the current CLI and `apps/workspace/packages/client/dist/index.js`.
These use an isolated Rust host and synthetic credentials or providers.
The provider fixture verifies refusal on password connections. The two policy
fixtures check owner-only Codex decisions, restart, unmatched questions and
untrusted ACP display names. Native permission behavior on other providers
still needs coverage. The terminal fixture checks the
public handle and uses the internal client for resize and live bytes.
The CLI allows terminal creation only inside the selected workspace.
The host fixture requires a sibling pilsner-relay executable. The directory
covers reviewed Pilsner invitations, exact registrations and explicit
checks. Identity replacement uses a scoped, single-use grant, verifies
the endpoint and identity pins, and explicitly revokes the old device.
Arbitrary connection descriptors and full multiplexed WebSocket channels
are still outstanding. The paired
route journey uses dedicated Pilsner grants to read another daemon's
active agents and timeline over a real loopback relay. The Chromium
Devices fixture verifies that closing a view or losing its grant clears
remote text. It walks every projected history page of a 15-turn fixture
and checks a 35-agent directory on desktop and phone widths. The SDK
checks actual workspace frames, distinct agent and workspace results,
malformed cursors, revocation and one-event history pages in both
directions. For exact envelope compatibility build the host-links
`route_codec` example and pass the binary and both frozen checkouts to
`node tests/host_route_codec.mjs BINARY PASEO_0201 PASEO_0213`.
Tests with the frozen packages are separate from these direct SDK checks.

`tests/background_visibility_journey.py` compares a legacy and modern
physical connection with the same logical client ID. It exercises both
inclusive scopes, default and exact-ID reads, one-row pages, sync resets,
live membership and release. The storage tests also check cursor binding.

Pass the CLI and a fresh capture path to `tests/workspace_waiting_journey.py`.
Run `node tests/workspace_waiting_codec.mjs DEPS PASEO_0201 PASEO_0213 CAPTURE`
with that file. The test compares waiting workspace descriptors with the
0.21.3 compatibility function and both schemas. The 0.20.1 pin predates
the exact workspace response, so only its descriptor is checked there.

Use the same capture procedure with `tests/rewind_epoch_journey.py` and
`tests/rewind_epoch_codec.mjs`. Compare modern retirement and legacy
replacement on one agent, including forward/backward cursors, projected
history, fork context, subscription freshness, search, restart and replay.
The comparison runs both frozen legacy epoch functions and message schemas.

Run `tests/frame_transport.mjs` with Node, the CLI and the two pinned checkout
paths (0.20.1 first). Set PILSNER_ESBUILD_MODULE to the installed application
esbuild module. Each pin uses its own protocol implementation against an
isolated daemon, checking a plain handshake, independent codec and chunk
negotiation, interleaved connections, multipart requests and replies,
ordering and malformed-frame shutdown. See [frozen hosts](frozen-host.md)
for the opposite direction using the Rust client.

Run `tests/mcp_paired_send_journey.py` with the CLI, MCP and relay binaries
in the same directory. It checks explicit Interact queue admission, refusal
of ambiguous targets and modes, replay after both hosts restart, and a
changed registration. The Rust `paired_mcp` integration suite also
withholds the receipt after admission and verifies one visible message
after reauthorization and retry. These are not live provider tests.

The supervised local host contract requires an explicit empty cleanup
list both with and without provider discovery. The unsupervised Rust
fixture checks omission. The recovery journey replaces the registration
while a worker holds a reservation, then verifies lost acknowledgement
and a later explicit retry. Native Codex quota transport is covered with
synthetic HTTP responses only; login discovery and live accounts remain open.

With the pinned source checkouts and installed workspace dependencies,
run these against the Rust CLI. The fixture verifies each checkout revision.

    node tests/explorer_codec.mjs target/debug/pilsner apps/workspace PASEO_0201 PASEO_0213 --live-download
    node tests/file_transfer_codec.mjs target/debug/pilsner apps/workspace PASEO_0201 PASEO_0213
    node tests/diff_codec.mjs target/debug/pilsner apps/workspace PASEO_0201 PASEO_0213 --require-modern --require-history --require-stash --require-branches --require-base
    node tests/provider_catalog_codec.mjs target/debug/pilsner apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/provider_jobs_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/close_items_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/daemon_shutdown_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/daemon_restart_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/terminal_drain_recovery_journey.py target/debug/pilsner
    python3 -B tests/terminal_service_drain_journey.py target/debug/pilsner
    node apps/workspace/scripts/smoke-daemon-restart.mjs target/debug/pilsner
    node apps/workspace/scripts/smoke-streaming-markdown.mjs target/debug/pilsner
    node apps/workspace/scripts/smoke-acp-markdown.mjs target/debug/pilsner
    python3 -B tests/daemon_settings_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/daemon_catalog_race_journey.py target/debug/pilsner
    python3 -B tests/password_management_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/pairing_offer_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/hub_enrollment_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/hub_permissions_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/hub_workspace_grant_journey.py target/debug/pilsner
    python3 -B tests/hub_status_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    node apps/workspace/scripts/smoke-hub-registration.mjs target/debug/pilsner
    python3 -B tests/creation_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/agent_skills_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    node apps/workspace/scripts/smoke-agents-skills.mjs target/debug/pilsner
    python3 -B tests/agent_import_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/agent_delete_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/project_contract_journey.py target/debug/pilsner apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/creation_disconnect_journey.py target/debug/pilsner
    python3 -B tests/creation_upgrade.py PREVIOUS_SCHEMA_26_CLI target/debug/pilsner
    python3 -B tests/script_tunnel_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/tunnel_exposure_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/editor_bridge_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/background_work_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/provider_children_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/legacy_worktrees_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/agent_resume_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/checkout_merge_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/checkout_discard_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/checkout_remote_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/checkout_status_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    node tests/forge_codec.mjs target/debug/pilsner apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/forge_create_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213
    python3 -B tests/forge_merge_journey.py target/debug/pilsner --sdk apps/workspace PASEO_0201 PASEO_0213

The streaming Markdown scenarios use gated synthetic Codex and bundled ACP
processes on the real Rust host. Verify live bold, noninteractive unfinished
links, completed links, Unicode, exact fenced code and separate turns after
reload. The ACP test covers the upstream rendering behavior without loading
its test plugin. Run both against the production web export and repeat on
native devices before platform qualification.

For workspace badges, give `tests/workspace_heartbeat_journey.py` the CLI
binary. Run `tests/mcp_watches_journey.py` alongside the MCP binary for
monitor start, replacement, permissions and queued-notice withdrawal.
The heartbeat background journey can also run without `--sdk`. The real
browser fixture is `apps/workspace/scripts/smoke-background-work.mjs`.

The child journey also runs without `--sdk`. With the production web app
built, run `node apps/workspace/scripts/smoke-provider-children.mjs target/debug/pilsner`
to open each child by name, inspect its history and reload the parent.

The checkout status journey requires both source pins and installed workspace
dependencies. It compares the SDK decoders, checks reply and update frames
and refuses any network Git command. The Rust workspace bridge tests can
run independently without those sources.

The forge journeys use disposable Git checkouts and a synthetic GitHub CLI.
Both SDKs send merge and auto-merge requests; the creation SDK cases replay
a successful operation and reject changed input. Omit `--sdk` to run the
independent raw-socket checks without upstream code.

The explorer checks create, rename, duplicate and delete for files and
folders, downloads and browser Origin. The diff check runs the actual
client stream parsers, including empty and binary files. The catalog uses
synthetic provider discovery and usage sources. The standalone Community
journeys below do not require an upstream source tree.

`tests/upload_retention_journey.py` takes the CLI binary and checks
reference protection and pruning in a synthetic Linux home. The storage
tests also check malformed databases and a committed, uncheckpointed WAL.

`tests/agent_delete_journey.py` exercises local and graphical deletion,
protected active work, heartbeat refusal, directory subscriptions,
reconnect and restart replay. It also exercises bulk preview, directory
boundaries, changed plan contents, cross-host refusal and partial retries.
Bulk plans are limited to 100 visible agents. They require confirmation,
never interrupt a live turn and never rescan at confirmation time.
The Rust `agent_delete_policy` test denies
an already selected target at commit and rechecks access on replay.

Run `tests/onboard_cli_journey.py` and `tests/acp_owner_journey.py` with
the built CLI to check new and existing homes and owner-only ACP settings.
Onboarding covers literal loopback TCP and port shorthand; Unix sockets
are outside this path. The explicit timeout is bounded to 600 seconds.
The CLI restart journey verifies keep and close requests through a local
owner connection, including real shell output across stop and start.
Pass `--delayed-receipt` after the binary to `tests/mcp_schedules_journey.py`
to delay one response past the ordinary command deadline and check replay.

The creation journeys use an isolated synthetic provider. They cover
owned progress, losing the creator socket, duplicate requests, a crash
during setup, and a disabled profile after agent registration. The upgrade
fixture creates both a directory and a Git worktree with nested agents
before switching binaries and replaying each request twice. Keep both
CLIs available alongside their own terminal workers.

Run `node apps/workspace/scripts/smoke-pairing-offer.mjs target/debug/pilsner`
with the adjacent relay executable and a production web build. The test
uses an isolated browser clipboard, explicit invitation generation and
stdin redemption in a second home. An independent decoder reads the
terminal code and the actual rendered app codes at 1380 and 390 pixels.
The scanner tests use simulated camera events. Native device qualification
and legacy Paseo pairing links remain open.

The password settings smoke uses two Chromium pages with distinct one-use
desktop tickets. Run `node apps/workspace/scripts/smoke-password-settings.mjs target/debug/pilsner`
after building the production web app. It checks local validation, live
updates on both windows and persistence across reload. The tunnel journey
uses real service processes, a synthetic forwarding binary and loopback
ports. The editor bridge exercises the legacy wire schemas, not client
methods that are absent from the pinned SDKs.

Pass the CLI binary to `tests/daemon_password_journey.py` for a real Linux
PTY, offline edits, competing saves and password socket rotation across
restart. `tests/pairing.py` creates a disposable relay and redeems an
owner-generated invitation. `tests/hooks_cli_journey.py` runs the Rust
terminal worker and checks `pilsner hooks AGENT EVENT` for Claude, Codex
and OpenCode, including ignored and malformed events. These are Linux
checks; vendor-installed hooks and native device pairing remain open.

Run `python3 -B tests/agent_run_cli_journey.py target/debug/pilsner` to
check launch workspace restrictions, child attribution, output formats,
model selection, labels, background flags, timeout and retry on a local
synthetic Codex host. The effective-model denial test lives in
`crates/daemon/src/mcp_create.rs`.

`tests/agent_reload_cli_journey.py` covers selectors, active interruption,
preserved queue IDs and continuation after a restart. The companion
`tests/agent_reload_history_journey.py` blocks a synthetic Codex read,
uses another socket to reload and inspect the same agent, and compares
raw history after replay and native divergence. Pass the CLI binary
as the sole argument. The Chromium archive fixture checks the visible
timeline count and same-thread continuation in a fresh browser profile.

`tests/agent_import_cli_journey.py` checks the two provider import aliases
and the independent Paseo snapshot command. `tests/agent_import_journey.py`
checks CLI and graphical attachment to a registered workspace, conflicting
directories, incomplete histories and receipt replay after restart. Run
both with the CLI binary as the only argument. The daemon's
`agent_import_policy` test checks denied local owners and password visitors
before any synthetic provider can be launched.

Run `node apps/workspace/scripts/smoke-import-session.mjs target/debug/pilsner`
after building the workspace web app. It uses disposable owner tickets,
two registered directories and synthetic Codex responses. It checks
scoped selection, restoration after reload, the host-wide picker, title
search, fresh-workspace placement and a second import into a specific
workspace sharing the same checkout without a new turn. A Playwright preload implements the
desktop ticket bridge for the test only.

`tests/project_cli_journey.py` covers removal refusal on a project with a
workspace, preservation of checkout files and replay after re-registering
the same path. Run the daemon test `project_remove_wire` for sequenced
deletion, a delayed snapshot, revocation at commit and reconnect.

`python3 -B tests/project_clone_journey.py target/debug/pilsner` checks
the CLI and graphical GitHub clone contracts against a disposable Git
repository. `apps/workspace/scripts/smoke-project-onboarding.mjs` uses the
real browser flow with local substitutes for Git and GitHub CLI. It covers
both pasted URLs and selecting a private SSH result after search.
`cargo test -p pilsner-daemon --test project_repository_picker` checks the
wire statuses and ensures denied or disabled requests start no tool. The public GitHub
host allowlist is narrower than Paseo's general Git URL parsing. Live
repository access and native OS coverage remain release checks.

Build the CLI and worker together: `cargo build --locked --workspace`. Run
`python3 tests/host_journey.py target/debug/pilsner`. This uses a disposable
home, a synthetic Codex app-server, real Git and a real shell. The native provider
integration is not an authenticated vendor run.

Run `python3 -B tests/hub_project_journey.py target/debug/pilsner` with the
Hub and connector binaries alongside the CLI. This fixture checks two
manual workflows in one revision, rejects incomplete bundles and confirms
exact prompt and receipt identity after restart. It compares plain text
with a nested prompt include, changes that file before and after deployment
and checks the exact provider calls on original and replayed runs. Missing
and invalid project input reaches no provider. A PTY selects a discovered
project workflow and cancels at the menu and required input prompts.
The same receipt replays through explicit flags and a dispatch-only key.
The project activity
contract also checks an offline worker beside an available worker.
`tests/hub_sequence_journey.py` exercises ordered jobs and fresh agents
with one public receipt, including replays across restart. It checks
conditional execution from typed inputs and prior results, exact worker
journals, and an all-skipped success with no extra provider calls.
Run the sequence fixture again with `--finish-execution-mcp` to check
one audit receipt per completed job, private output and retry behavior.
`tests/hub_execution_mcp_journey.py` exercises the stateless endpoint with a
synthetic worker, including discovery, validation, retry and revocation.
The connector process fixture drops a reply after submission. Provider
tool injection, session tools and integration delivery are separate checks.

Both sequence modes exercise local schema definitions, escaped keys,
typed route selection, malformed results and reference expansion in the
worker claim. With application dependencies installed, run
`node tests/hub_schema_reference.mjs PINNED_HUB_CHECKOUT`. It loads the
validator from Hub commit `8f090525` and checks its locked Ajv version,
finite choices, results and MCP arguments against those same vectors.
The project installation fixtures additionally reject cyclic, external and
over-budget schemas on SQLite and PostgreSQL.

Both enumerated output values select the expected model. A skipped
producer cannot supply a route; a false consumer condition skips that
lookup. The HTTP fixtures include candidate revocation before selection.
The same two-worker fixture runs once with direct output selectors and
again with a named fallback and an alias for the paired agent. It changes
the operator grant before completion, rejects a hidden prompt reference
and checks explicit input precedence after reopening the store. A single
computed step needs only the selected worker to be online.
Named-value checks include indirect self and forward references, cyclic
declarations, input fallback, first-prompt expansion, chained multiline
substitutions, and exact result storage on both database backends. They
also check that failed and unfinished runs have no final value object.
Inline prompt checks include input-only fallbacks without a declared
value, inactive invalid branches, missing results and inert inserted text.
The Hub project tests exercise mixed workers, expiration, invalidated
grants, aggregate prompt limits and missing successor records. The
activity browser fixture checks redacted progress at desktop and phone
widths. No external service is used.
The companion `tests/hub_connection_journey.py` checks one-use enrollment,
private storage, identity-only polling, login isolation, an interrupted
exchange, and online and local-only disconnects. Both use the native
connector polling protocol and a local home on Linux.
Run `python3 -B tests/hub_init_journey.py target/debug/pilsner` to exercise
interactive setup through a Linux PTY with a local repository and a
configured fixture model. It verifies that deployment is opt-in, a changed
file blocks installation, and an existing Hub definition is preserved.
The same fixture checks authorized and unauthorized Slack and Discord
actors using local normalized events. Run `python3 -B tests/hub_run_journey.py
target/debug/pilsner` for the interactive manual trigger menu, missing inputs,
cancellation, script output and deduplication against a disposable Hub.
The separate `tests/hub_onboarding_journey.py` fixture begins with no saved
worker and no active workspace. It exercises the CLI approval link against
the local decision endpoint, presence-only enrollment, decline and resume,
an exact workspace grant and optional deployment.

Install the client with `npm --prefix apps/workspace ci`, then
`npm --prefix apps/workspace run build:web`. From the repository root run:

    node apps/workspace/scripts/contract-host.mjs target/debug/pilsner
    node apps/workspace/scripts/smoke-host.mjs target/debug/pilsner
    node apps/workspace/scripts/smoke-queue.mjs target/debug/pilsner
    node apps/workspace/scripts/contract-switch.mjs target/debug/pilsner
    node apps/workspace/scripts/smoke-switch.mjs target/debug/pilsner
    node apps/workspace/scripts/contract-freshness.mjs target/debug/pilsner
    node apps/workspace/scripts/smoke-fork.mjs target/debug/pilsner
    node apps/workspace/scripts/contract-labels.mjs target/debug/pilsner
    node apps/workspace/scripts/contract-projects.mjs target/debug/pilsner
    node apps/workspace/scripts/contract-project-config.mjs target/debug/pilsner
    node apps/workspace/scripts/contract-project-icons.mjs target/debug/pilsner
    node apps/workspace/scripts/contract-workspace-attention.mjs target/debug/pilsner
    node apps/workspace/scripts/contract-terminal-activity.mjs target/debug/pilsner
    node apps/workspace/scripts/smoke-project-icons.mjs target/debug/pilsner
    node apps/workspace/scripts/contract-project-onboarding.mjs target/debug/pilsner
    node apps/workspace/scripts/smoke-project-settings.mjs target/debug/pilsner
    node apps/workspace/scripts/smoke-project-onboarding.mjs target/debug/pilsner
    node apps/workspace/scripts/smoke-projects.mjs target/debug/pilsner
    node apps/workspace/scripts/contract-directory-sync.mjs target/debug/pilsner
    node apps/workspace/scripts/smoke-directory-sync.mjs target/debug/pilsner
    node apps/workspace/scripts/smoke-labels.mjs target/debug/pilsner
    python3 -B tests/workspace_annotations.py target/debug/pilsner
    python3 -B tests/mcp_workspace_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/mcp_scripts_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/script_cli_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/mcp_provider_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/provider_cli_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/acp_bundled_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/acp_models_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/explorer_entries_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/file_download_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/file_transfer_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/file_watch_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/checkout_history_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/checkout_stash_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/checkout_branch_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/forge_read_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/muse_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/muse_images_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/permit_cli_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/mcp_activity_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/mcp_schedules_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/schedule_cli_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/mcp_heartbeats_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/heartbeat_cli_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/schedule_wire_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/mcp_watches_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/mcp_voice_journey.py "$PWD/target/debug/pilsner" --voice-codec apps/workspace/packages/protocol/dist/messages.js
    python3 -B tests/dictation_journey.py "$PWD/target/debug/pilsner" --voice-codec apps/workspace/packages/protocol/dist/messages.js
    python3 -B tests/live_voice_journey.py "$PWD/target/debug/pilsner" --voice-codec apps/workspace/packages/protocol/dist/messages.js
    python3 -B tests/mcp_notify_journey.py "$PWD/target/debug/pilsner"
    python3 -B tests/mcp_terminal_journey.py "$PWD/target/debug/pilsner"

The contract test checks inbound and outbound messages against pinned schemas.
The browser test requires Chrome, Python and an isolated loopback host. It uses
a generated password and an empty user profile. It verifies workspace selection,
WASM projections, legacy agent creation, streamed output, a deliberate disconnect,
recovery without duplicates and a second prompt. The contract test checks both
creation protocols, the expected response discriminator for each correlated
request, editor revision conflicts, a permission denial and terminal replay.
The queue browser journey exercises the production composer and checks paused
state before disconnect as well as edits from another client while offline.
The synthetic provider log and persisted timeline must agree after promotion.
The direct handshake fixture also exercises close-only and structured errors,
scoped hello rejection, duplicate greetings and a single 17 MiB input frame.
Run `tests/crash_journey.py` on Linux with an absolute path to the CLI to
exercise recovery after killing an isolated daemon mid-turn and mid-rewind.

For WIRE rows, verified means a codec roundtrip against the pinned v0.21.3
client using the referenced test. It does not qualify the full feature on every
platform. Evidence paths are validated against the tree. The release check
must pass separately from ordinary development CI.
