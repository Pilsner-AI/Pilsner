# Remaining acceptance work

Read progress.md first. Keep verification granular in parity.json. Run
scripts/parity.py --release to see whether the evidence gate is open. One
row can refer to a protocol frame, screen or entire integration; counts
are not a percent-complete estimate.

Current focus: terminal latency under concurrent load, native Android
and desktop interactions, scoped cross-workspace delegation, provider
qualification and public distribution. The owner-only graceful restart
setting, usage cache isolation, worker-specific trigger deployment,
subfolder Changes, and schema 33 to 34 rollback passed targeted checks.
The independent Community export at fd63cc6d passed 172 offline journeys
after the locked Rust suite. All seven CI jobs passed at dfbcbab5.
Refresh the full integrated jobs after the next changes.
No long soak is scheduled.

The current integrated ledger has 1,551 verified, 3 inventoried and 115 excluded
parity rows. The current Linux candidate archive is recorded in
`docs/release-readiness.md`; production publication remains blocked until the
remaining parity, native-platform, external-integration and commercial
qualification evidence is current.

The private development checkout is `/srv/meshify/.meshify-work/projects/pilsner`.
The public product repository is `Pilsner-AI/Pilsner`; keep production
qualification evidence current before stable publication.

The 2026-12-24 GitHub App review found Dependabot alert #293 (`rsa` via
`openidconnect 4.1.0`). It is dismissed as `tolerable_risk`: Enterprise only
uses RSA for public OIDC signature verification, while `openidconnect 4.1.0`
still requires `rsa ^0.9.2` and no compatible patched release exists. Alert
#268 (`glib` in the GPUI native dependency) was dismissed as `not_used` because
that experimental renderer is outside the Community and Enterprise production
builds. Evidence:
`/srv/meshify/.meshify-work/build/pilsner/evidence/dependabot-alert-268-dismissed-20261224.json`.
The currently open Dependabot PRs 40, 41, 71, and 75-83 are not merge-safe because
their browser, Community, package, or native qualification checks are failing
or historically incomplete. Do not merge them automatically. Evidence:
`/srv/meshify/.meshify-work/build/pilsner/evidence/dependabot-review-20261224.json`.

| Milestone | Remaining work, in dependency order |
| --- | --- |
| M0 | Review the remaining dependency groups. Complete reference captures, attribution inventory and upstream baselines. |
| M1 | Complete capability negotiation, migration and execution beyond the two releases' verified discovery and inspection paths. Validate physical-socket fairness under concurrent large transfers, relocated worktrees on restore and crash during initial resource reservation. |
| M2 | Connect remaining provider-specific options, OpenCode variants, ACP extensions and account usage sources. Verify non-image uploads, Windows private previews, upload retention controls, cross-host senders, handoff tool summaries, additional switch adapters, non-Codex rewind, file restoration, child sessions, runtime resumption and permission coverage. Close graphical worktree/service and forge gaps. Qualify Codex rewind and other providers on separate test accounts. |
| M3 | Complete native bindings, draft/cache recovery, Markdown, tabs, browser surfaces, source control review and remaining desktop/mobile interaction paths. Profile representative projects. |
| M4 | Finish bundled usage/tunnel equivalents, voice, notification delivery, mobile packaging, SDK compatibility, cross-host workflows and background helpers. Expand the Android 16 emulator run beyond direct chat and terminal recovery to relay, accessibility and device testing. Qualify client exports and unsupported native references beyond the large mixed-provider and interrupted-import fixtures. |
| M5 | Finish provider-specific Hub outbound workflows, OAuth, gateway integrations, advanced calendar choices, membership and legacy import. Qualify actual integrations and customer deployments beyond 46 isolated PostgreSQL checks including dump/restore. |
| M6 | The 1,000-machine enrollment and redistribution opt-ins, management suite and managed-host suite now pass on the SSD. Qualify real deployments beyond the loopback exercise, central PostgreSQL, additional identity providers and console workflows beyond the Keycloak OIDC/SAML run. Verify cross-host authority changes. |
| M7 | Complete hook coverage. Qualify history and restore across signer rotation, concurrent administrators and distributed deployments. Expand named machine groups beyond exact signed batches of 100 enrolled targets. Review policy simulator coverage and content auditing. Qualify audit holds across distributed stores. Qualify required audit streams with external collectors. Repeat the optimized synthetic fleet run on dedicated hardware with PostgreSQL and distributed refresh. |
| M8 | Hosted Checkout, CLI-forwarded signed invoices, paid proration, offline activation, access-key recovery and period-end cancellation passed in test mode. Qualify public webhook delivery, automatic Stripe renewal, invoicing and machine replacement across installations. Live purchases remain disabled. |
| M9 | Run performance and bounded recovery checks, native OS/device qualification and signed update rehearsal. Close remaining parity and licensing evidence; verify the chosen glass branding, confirm pricing, seller and distribution before publishing. |

The long soak is canceled. Investigate the earlier WAL deadline misses with
bounded foreground workloads. Keep the original operation deadlines and check
replay receipts, work preservation and unconfirmed replies after restart.

The 30-pair release startup comparison passed on Linux for Pilsner and both
pinned Paseo hosts. Pilsner's fresh and warm medians were 128 ms and 13 ms,
with 29.6 MiB median RSS. The raw result is
`/srv/meshify/.meshify-work/build/pilsner/evidence/host-startup-941aeb56.json`.

The intermittent skill publication failure reproduced as a configuration
lock conflict after the prior selection import. Commit `006f0378` adds explicit
unlock and tests an inherited file description. Verify in the next clean export.

The same runner run also exposed a separate Docker Desktop permission issue:
the terminal replay fixture created its runtime directory with mode 0755 and
the CLI correctly refused it. CI now enforces `umask 077`, uses the Docker
work volume for Rust tempfiles, and explicitly sets the fixture runtime mode.

The package qualification passed on 2026-12-24 after bootstrapping trusted CA
certificates from Debian's signed HTTP metadata and switching subsequent apt
operations to HTTPS. Community Hub/host/relay and Enterprise management/
managed-host images all built and passed health, UID and executable smoke
checks. Evidence:
`/srv/meshify/.meshify-work/build/pilsner/evidence/package-build-20261224-success.json`.

Subscription compatibility: qualify remaining attention, permission,
catalog and terminal interactions on older sockets. Keep agent and terminal
visibility scoped; do not introduce blanket legacy broadcasts. Check
simultaneous transfers under pressure and reconnect after an active release.

Settings: qualify Windows owner edits and installed desktop/mobile clients.
Non-provider daemon settings beyond idle cleanup and agent profiles need
their own live behavior and policy checks before enabling graphical writes.

Crash recovery: the first f68383ee Community run missed the 12-second
second-scenario endpoint deadline. Two direct repeats and a full unchanged
export rerun passed. Preserve the deadline and collect launch state and
safe log markers on recurrence; no root cause is established.

SSH fixture: creation and then pause exceeded the 20-second deadline in
separate runs on the f2823b0d export. Its unchanged full repeat passed.
Retain the deadline; use the new bridge-entry and JSON-completion flags
to locate any recurrence before attributing it to a transport phase.

Explorer: qualify the installed desktop and mobile flows. The two pinned
protocols passed file, folder and download frames. Verify remote delivery
through SSH and relay beyond the two local session SDK checks. Implement
downloads beyond Linux x86_64/aarch64
with procfs. Folder duplication and nonempty deletion require Linux with
`openat2` and no-replace rename. Other platforms, larger trees and
copying symbolic links still need work. Confirm recovery of interrupted
staging on the supported filesystems.
Qualify the 128 MiB content guard for both operations on the runner
and native Linux filesystems. The last digest check cannot prevent an
external process from continuing to write through an open descriptor.

Provider children: qualify live Codex and other adapters, historic backfill
and Paseo child import. The current host observes native spawn bindings per
provider run. No native session scan or automatic child runtime recovery.
Qualify larger histories beyond the bounded local window, tool-rich
conversations, real devices and nested interactions.

Worktrees and resume: qualify native installation paths. The legacy worktree
routes cover local Git and approved HTTPS change requests. Qualify live forge
access, other remotes, naming assistance and safe explicit removal. Verify real provider
handles and supported resume settings; unknown sessions require import.
Three medium alerts remain: callback-based glob 6/7, GLib and RSA.
PRs 73 and 74 are merged. The terminal search add-on and matching core
passed the Linux browser tests. Verify the new native application builds.
Expo sharing, clipboard and localization require coordinated Expo 58 native
qualification. The #72 module scripts update passes with a scoped glob 14
override. Eight other callback-based consumers still require parent changes.

Bundled skills: qualify provider discovery in real installations and support
other native filesystems. Linux does not install automatically, replace
locally edited files, or migrate an old application's skill directories.
Confirm recovery of hidden staging data after machine loss on native hosts.

Hub registration: qualify the Unix owner flow in installed clients and live
infrastructure. The picker supports an initial set of up to 16 active
workspaces. To expand access, use the CLI with an exact allowlist and fresh
operator authority. Verify larger selections, revisions of existing grants
and Windows private registration storage.

Background work: Claude and Oh My Pi rosters are read-only within a live
turn. Qualify the real extension and provider versions. Add authenticated
per-job controls only with confirmed native targeting. Codex needs a
retained app-server connection and an inventory after verified root turn
settlement. OpenCode needs the v2 shell events and a session-owned list.
Check distributed permissions, long-lived updates and native devices.

Graphical lifecycle: qualify installed Unix clients and Windows supervisor
launch, managed and foreground restart, and orphaned child processes beyond
the direct PTY children. Implement reviewed reconciliation when an unconfirmed
worker is no longer reachable. Do not replace its receipt with another worker.
The background restart preserves the original loopback address; use CLI
restart to change listeners. Batch close currently archives idle agents only.
Qualify active agents, larger selections and native desktop windows.

Markdown: verify the renderer on native devices and long conversations.
The Rust fast path covers top-level fenced code, not arbitrary Markdown.
Benchmark full rendering, editor interaction and scroll latency. Verify
recovery through other transports and older daemons without live hints.

Git: qualify cached checkout facts on native clients, shallow histories
and unusual remote layouts. Status refuses indirect configuration and
unsupported checkout filters. Qualify selected discard on installed clients and other platforms.
Support staged deletions, unrelated staged content, content filters and
unborn branches only with verified recovery of the original bytes.
Qualify local merges in installed clients, unusual checkout layouts
and concurrent changes outside the daemon. Merge to a base currently
requires that branch to be checked out in a separate, registered worktree.
The local collision check refuses ambiguous path overlaps and disables
directory rename inference. Qualify remote Git on live SSH and HTTPS origins. The first push/pull
path requires the same branch on origin and refuses non-fast-forward
pulls, submodule updates, URL rewrites and private HTTPS helper setups.
Qualify larger commit histories, multiple remotes on live checkouts
and patches above the 256 KiB display limit. Verify the installed UI and multi-root
binary stream routing beyond the two pinned SDK fixtures.
Verify stash selection in installed clients and concurrent external
Git changes. The wire format specifies a mutable reflog index, not
an immutable object ID. Larger stash lists and external filter setups
remain unsupported.
Branch rename and managed base selection passed both pinned SDKs
locally. Check remote tracking, concurrent external edits and installed
clients. Configured GitHub refresh and six read requests passed with
a synthetic CLI. Qualify live accounts and other forge families, review
threads and larger timelines. GitHub create, merge and auto-merge passed
synthetic CLI and replay checks. Qualify on separate test accounts, including
GitHub Enterprise, busy repositories (100 open PRs currently refuses merge),
merge queues, branch protections and partial provider outages. Verify
provider-specific operations on other forges. Creation currently requires
an already-pushed branch; no automatic push or fork creation is attempted.

Bundled ACP: qualify Hoplite installation and provisioning on a dedicated
test workspace. Qualify Goose configured inventory, switching and native
model fallback on a vendor CLI. Verify Hermes legacy aliases, terminal
activity and edit approvals with a dedicated development profile.
Verify Antigravity version reporting, status, skill loading,
approval modes, subagent activities, delayed tool completion and manual
quota refresh on a test account. Its native usage command is Unix only.

Muse Code: qualify the native MSP transport on a separate test account.
Qualify interactive questions and public summaries against live versions.
Child approvals, full access, steering, native image qualification,
skills, MCP configuration, child sessions, tool history and live quota
collection are open. A request without a supported one-use choice or a
matching active stage cannot grant access. Resume uses Pilsner's own persisted history.

Onboarding: qualify Windows and native installers. The Unix local command
does not configure hosted pairing, enroll a device or download models.
ACP: qualify boolean profiles with real vendors and late history after a prompt on a live test peer. Both advertised
load and resume-only paths now suppress replay before the prompt. Kimi
usage still needs live regional endpoint checks; CLI credential discovery
and renewal are outside the explicit environment configuration.
GPUI: generate native autolink dependencies, qualify the pinned renderer
and verify the 17 skipped driver tests with a disposable display/profile.

Agent run: qualify structured responses on dedicated vendor accounts,
including providers without native schema support, and verify remote hosts,
native environment precedence and real forge checkout recipes. The native
Codex contract is stricter than the general CLI validator.

Agent reload: qualify the native history reads with dedicated test accounts.
The prefix comparison supports complete plain text turns and up to six
public Codex summaries before the final reply. Tool calls,
steered turns, older imports without an acknowledged ID, native
child sessions and other providers require separate mapping and tests.

Session import: the local owner can list scoped or host-wide Codex metadata
and attach supported threads to an existing workspace or a fresh one at
an active registered project root. Additional providers, unregistered
roots, sessions beyond the bounded scan, host-wide browsing of ambiguous roots,
native mobile/desktop builds and live provider tests remain. A native
attachment is separate from a whole-installation Paseo snapshot import.

Project removal currently forgets empty registrations only. Upstream
multi-workspace archival, live remote administration and recovery of
interrupted project teardown require separate design and qualification.

Agent deletion: local previews are limited to 100 visible agents in active
workspaces. Confirming a saved selection never interrupts live work. Review
retention of local confirmation records, larger selections, managed authority
and installed desktop/mobile confirmation flows.

SDK: exercise routed host administration, authenticated parent creation,
agent permissions and the remaining workspace methods. Tool policies need
native identification beyond Codex command and file callbacks, verified
MCP identities, provider-specific denial messages, schedule support and
managed policy integration. Never infer names from ACP titles. Test configuration
against live IPv6 loopback and more provider catalog failure paths. Qualify
relay failover separately from the single-node attachment timeout and sync.

Paired hosts: qualify live remote grants, upstream descriptor compatibility,
explicit connection replacement and recovery after a lost remote grant reply.
Local add uses only an authenticated invitation. Inspect, update, disable,
enable and removal operate on existing registrations. The owner SDK and
Devices view now read these registrations on Unix. The owner can explicitly
check reachability via an authenticated status request. The SDK now opens
one-hop, active agent/workspace and timeline views through device grants.
Interact also allows explicit queued prompts through the SDK and host-level
MCP. Qualify cross-host agent senders, steering, interruption and provider
completion separately from replayable queue admission. Verify concurrent directory
edits beyond the tested move to the front, live subscriptions, native
Windows storage protection, multiplexer flow control, other routed
operations, large binary transfers and real remote devices separately.
Investigate the one list_workspaces refusal after an MCP grant replacement
(paired-mcp-integrated-116-01.log); four unchanged reruns passed. Preserve
the original deadline and require fresh authorization on every read.

Usage: qualify the native Codex, Copilot and Cursor requests against dedicated
vendor test accounts. These adapters accept explicit host token variables;
profile discovery and token renewal are not implemented.

Terminal response: the packaged Xvfb marker missed 35 ms p95 on both typing
and scrolling at 20 streams. A guarded immediate refresh helped DOM timing
but regressed typing pixel p95 twice. See performance.md. Investigate the
browser frame and presentation path with accelerated rendering, and test
a slow consumer and native displays.

Directory follow-up: measure large snapshots and concurrent reconnects on
reference hardware. Verify native clients and very large paginated fallbacks.

Daemon configuration: check non-Unix edits and native installer sandboxing.
Script tunnels: qualify real Cloudflare Tunnel and Tailscale Funnel hosts,
across Linux kernels and through service restart. The target-scoped picker passed with two live
services and synthetic forwarding. The graphical exposure wire supports a single trusted workspace per profile.
Verify real forwarders and non-Linux ownership enforcement. The inventory now includes the nine dedicated
tunnel messages in the frozen protocol module.

The Unix password command uses a private terminal and Pilsner verifier;
upstream password-file migration, OS credential-store support and native
Windows entry still need qualification. Pairing uses a scoped invitation
with a configured relay. Verify Pilsner invitation QR scans with real cameras
on iOS and Android. The CLI and rendered app codes passed offline decoding.
Paseo pairing links and direct mobile relay sessions remain open.
Verify provider hook installation on real terminals and add cancellable
non-Unix input for payload-based Claude notification events.
Linux packaged startup, reattachment and a changed port on restart passed.
Dynamic listener replacement without restart is not supported: reload reports a
restart instead. Retain explicit scope checks and local identity validation.

Worktree setup: qualify remote and non-Unix execution, change-request
approval and archival during interruption. The trusted local worktree path
never replays a failed or uncertain command. Explicit setup is unavailable
over the SSH bridge. Graphical project add, open, create-folder and settings
have Linux contract coverage. Verify desktop directory picking, mobile and
Windows/macOS file identity and concurrent external writers. The Linux
clone path has offline CLI, graphical and disconnect coverage; qualify
live GitHub picker and clone with a dedicated test account, non-GitHub
remotes, recovery after abrupt process
termination, and safe publication on other platforms.
Project icons: verify mobile acquisition and rendering, mixed trees beyond
the automatic scan and cache budgets, supported vector formats and additional
ICO, GIF and WebP layouts.

Hub standalone triggers use Pilsner YAML. Project installation and dispatch
support up to 32 named manual workflows of 1 to 16 ordered steps with an
operator-granted environment and provider,
including optional model, mode and thinking settings. The CLI includes
referenced prompt files and Hub resolves them at deployment.
Typed inputs and interactive discovery are available for project prompts.
Direct references and bounded concatenations of finite choices can select
a complete named agent or registered environment. Routing also supports
required prior boolean and enumerated or constant string fields. Bounded
expressions can share a named choice across environment and agent. Keep
unbounded strings, context and manual prompt text out of authority. Direct
previous-step fields work in prompts and scalar step conditions. The connector
can submit the finished turn via the job-scoped finish_execution tool.
Complete provider-native tool invocation, session MCP, scoped attachments,
reply and integration tools, schema features beyond bounded local
definitions (including combinators, patterns and formats), external
catalog synchronization, live daemon validation and the remaining project
lifecycle. Integration metadata currently comes from the operator, not
provider OAuth discovery. Qualify Hub login, logout and trigger export on
other platforms. Complete protected non-Unix credential storage, interactive
legacy project input handling and remote daemon enrollment. Guided setup
can enroll a fresh local home with a running daemon. Qualify simultaneous
workspace creation from separate clients; the preflight recheck and
ordinary create request are separate operations. Qualify Slack and
Discord against external integrations, provider execution modes on
live accounts and non-Unix terminal input. The local Unix
CLI can enroll, inspect and revoke a polling connector. The upstream daemon
socket and cross-platform private storage remain open. The current approval
page uses a scoped organization key; browser membership sessions remain open.
CLI deployment is sequential after validation and is not a batch transaction.
Explicit idle limits use the polling connector's current-turn observations.
Qualify native daemon event timing, very short windows and slow remote
connections against the frozen upstream service.

Dependency remediation: commit `b0bdd543` patches the current JavaScript parser
findings in the workspace and frozen fixtures (`es-toolkit` 1.53.1, `jsdom`
28.0.0, `@types/jsdom` 30.0.0 and `parse5` 8.1.1). Focused DOM tests,
dependency-tree validation and both fixture CLI smoke checks pass; wait for
GitHub's next Dependabot scan before treating the remote alerts as closed.
Commit `34be01b1` updates Axios to 1.21.0 in the workspace and desktop package;
the same six DOM suites and a clean `npm ls axios` pass. Domutils remains at
the supported 3.x/4.0.2 branches for css-select 5 and React Native SVG. A
forced domutils 4.1/css-select 5 combination fails the adapter contract, and
css-select 7 is not accepted by the current React Native SVG dependency. GitHub
alerts 389-400 are dismissed as tolerable risk with that limitation recorded;
reopen and remediate them when an upstream-compatible release is available.
Preserve the historical measurements and use the
separate patched-transport-3 track for new runs. The benchmark alerts cleared
at c8ad964, before six new SemVer findings across graphs. At 0575683 there
were 46 open alerts, none critical. At 7f9044c there were 40 open, none
critical. Expo Router still requires the affected decode branch; the
standalone navigation package removed at f5c03ee was unused. Check the
next parent releases and qualify the coordinated Cargo upgrades. Only the Enterprise management
service now resolves OpenID Connect 4.1.0, which depends on RSA ^0.9.2.
The fixed version requires 0.10. The Linux
GPUI renderer uses the GTK 3 family and GLib 0.18. Verify the parent
upgrades, including platform tests, before changing these major versions.
Rerun packaging and browser checks on the client lock changes.
Vitest 5.1.2 and the shared graph passed. Dependabot #67 replaced #66 and still mixes React
Native 0.89.0 with a Metro runtime pinned to 0.86.3. Retest independent
updates separately. Its zod-aot 0.21.9 upgrade previously failed 28 protocol
cases. The 4f35f15 review found 22 high, 17 medium and one low alert. Expo
57.0.34 passed the local config suite but closes no alerts. Clipboard and
localization PRs #41 and #40 require Expo 58. Six candidate patches need web and native qualification;
do not bypass peer resolution or remove existing behavior to upgrade.

At 86cef36 the 32 remaining alerts included no critical findings, 21 high,
ten medium and one low. All six css-what alerts have closed. The 22
remaining tar alerts require at least 8.0.2 across all three paths.
The 2026-12-16 registry check found that app-builder-lib 26.18.1 still
requires tar ^7.5.7. Even the builder 27 alpha uses @electron/rebuild
4.2.1, whose node-gyp ^12.2.0 excludes the tar 8 migration in node-gyp
13.2.0. EAS CLI 28.4.1 still pins tar 7.5.22. The installed 7.5.24 is the
latest 7.x at that check. On 2026-12-21 the stable parent packages still
did not select tar 8. Graph f89f564 uses parent-specific overrides; the
three archive consumers, native addon, packaged Linux desktop, SDK and
browser passed. At 106bacf, eight medium alerts remained: glob (3),
minimatch (2), ts-deepmerge, GLib and RSA. Recheck the matcher changes
at b0549a0 on GitHub and qualify native macOS/Windows packages.
EAS CLI 28.4 uses a narrow patch for the named merge export in
ts-deepmerge 8. Recheck this on upgrade; 28.5 still expects the removed
default export. Nine glob consumers need parent upgrades, including the
Expo/Jest and Electron packaging chains. The current 14.x export is
not callable like 6.x or 7.x. See glob-243-consumers.log.
The GPUI native menu path through muda 0.15.3 resolves GTK 0.18 and
GLib 0.18.5 in its lockfile, even though the Linux tray uses a separate
backend. Qualify a menu upgrade on its target platforms. OpenID Connect
4.1.0 requires RSA ^0.9.2. The independent SAML RSA 0.10 dependency
cannot replace this requirement.

CLI schedules: compare human-readable output and errors across versions;
exercise real remote installations with legacy hosts. The synthetic SSH
endpoint covers all schedule command types and idempotent dispatch. See
tests/ssh_journey.py and tests/schedule_cli_journey.py.

MCP lifecycle: qualify live provider launches, durable cross-host completion
observation, Codex instructions and mode changes with real vendor accounts.
Qualify GitHub, GitLab and Gitea-family checkouts against live forges and
complete trusted worktree setup, teardown and recovery. Archive keeps the directory and
refuses active scripts and agents. Registered destinations have local labels
and a last-attempt result; qualify long-lived availability with remote peers.
Profile usage matches configured host accounts by provider and exact model,
including configured aliases and defaults. Verify against live accounts.
OpenCode variants have synthetic adapter coverage; qualify them on a real
CLI and verify behavior when the vendor chooses an implicit model.

MCP watches: qualify live forges, verify activity under sustained churn
and decide how to handle histories beyond the bounded page budget. Test closing a worker during loss of
its provider and ensure already closed sessions retain their native thread.
M4.08: verify real microphone capture, noisy rooms, vendor transcription
and native playback. Hands-free detection, interim and final dictation
and output playback have synthetic wire evidence.

MCP scheduling: qualify scheduled launches against live providers, large
repositories and managed hosts. Verify recovery of interrupted Git setup,
and track the deliberate retention of archived run checkouts. MCP terminal
coverage is Linux only. Recheck native key modes
and capture on Windows and macOS. Qualify provider settings with real
vendors and qualify owner-declared mode transitions with native providers.

Vendor-operated remote control and managed cloud agents (M10 and M11) are
deferred. They are not prerequisites for any self-hosted build.
