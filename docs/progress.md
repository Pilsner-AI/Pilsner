# Integration evidence

## 2026-12-28 UTC: Roam collaboration foundation

- Added Rust domain roles and capability checks for Viewer, Participant, Editor,
  Admin and Agent identities.
- Added host schema 35 for workspace memberships, invites, expiring presence,
  and collaboration audit events, with storage round-trip coverage.
- Added versioned collaboration request/response contracts for snapshots,
  subscriptions, invites, membership changes, presence and scoped actions.
- Added the initial `/roam` product page and self-hosting/role documentation.
  Static site analytics and contact tests pass across 60 pages.
- Added `pilsner-remote` signed channel tickets for the hosted Remote add-on,
  with audience, expiry, scope, tamper and content-leakage tests. Added the
  client-side collaboration capability and presence model with unit coverage.

## 2026-12-28 UTC: current head and release checks

- Private and public `main` are synchronized; the private
  repository remains active and private as the development source of truth.
  It is intentionally not archived.
- The parity ledger validates at 1,551 verified, 115 excluded and 3
  inventoried rows. The daemon timeline tests (3), app stream tests (75), GA4
  policy checks (59 pages), and contact worker tests (9) pass on the Meshify
  volume.
- The latest Claude browser rerun passes the authoritative rejected plan row,
  follow-up, reload and conversation order. `WEB-31C214469EF0` remains open
  for the background/monitor suite.
- The current head builds cleanly with the locked Rust release workspace. The
  seven-executable Linux candidate is recorded in
  [release-candidate-0d16253b](evidence/release-candidate-0d16253b.md) with
  SHA-256 `5cf7f83623253ad217eeeab550c129510a0951f53d399472a16d75cdb2878d88`.
- Android invitation routing now passes the live camera flow on the guarded
  Android 16 AVD, including malformed-code rejection, native review, explicit
  confirmation and paired-reader startup. iOS and native owner-tile geometry
  remain open.

## 2026-12-28 UTC: Claude canceled-plan persistence attempt

- The Rust daemon now persists Claude plan resolutions that end through
  cancellation, timeout, provider shutdown or missing listeners, and projects
  them as rejected plan history. The focused daemon projection tests pass.
- The current Chromium loopback run reached the pending plan and
  `CLAUDE_STEER_RECEIVED`, but the rejected plan card still did not render after
  the follow-up. The browser blocker remains open; the next investigation is
  the live timeline delivery/reconnect path rather than storage persistence.
- Flushing resolved plan frames immediately in the viewed timeline owner did not
  change the focused browser result. The pending plan and follow-up still pass,
  while `timeline-plan-card` remains absent.

## 2026-12-28 UTC: native pairing follow-up

- The [current Android bundle](evidence/mobile-245-camera-pairing.md)
  opened the native scanner on a fresh Android 16 AVD. The valid fixture QR
  fit inside the on-screen guide, but the scanner did not reach review.
  Native owner tile geometry, camera redemption and the iOS composer
  scenario remain open; this Linux slot has no Xcode simulator.

## 2026-12-28 UTC: current distribution rehearsal

- Rebuilt and packaged the Linux x86_64 candidate from `6d49fb9c`.
  Two archives compared byte for byte. The beta.1 updater staged and
  installed the rehearsal-signed beta.3 archive. Four signed updater tests
  passed, including rollback with an authenticated worker. The public
  beta download also matched its GitHub digest.
- Consolidated the bilingual beta series and refreshed the app's bundled
  notes, restoring the public catalog and release planning checks. See
  [distribution evidence](evidence/distribution-rehearsal-20261228.md)
  for the remaining native and stable release gates.

## 2026-12-28 UTC: source synchronized to both repositories

- The public and private `main` branches now both point to `283b1ca2`
  (`Present public beta on website`). The public repository remains the
  release-facing checkout; the private repository remains the development
  checkout.
- The organization GitHub App issued repository-scoped write tokens for both
  repositories. No personal GitHub CLI login or deploy-key write access was
  used.

## 2026-12-28 UTC: public beta website refresh

- The website now presents the public `v0.2.0-beta.3` beta as the primary
  download channel. When no stable release exists, the beta is visible by
  default rather than hidden behind a query parameter; stable qualification is
  labeled as in progress.
- Homepage, guides, comparisons, changelog and provider articles now describe
  the public beta and the single Pilsner product with Enterprise capabilities
  unlocked by licensing.
- The production Worker was deployed as `bef34954-5dc3-4348-9073-f972db705baa`
  from the verified Meshify build at `pilsner.app` and `www.pilsner.app`.
- Rust exporter compilation, Wrangler dry run, analytics policy checks and
  HTTPS checks passed. Browser automation was unavailable in this shell because
  the Playwright module is not installed; the existing site browser evidence
  remains unchanged.

## 2026-12-28 UTC: public beta launch

- `Pilsner-AI/Pilsner` is public at https://github.com/Pilsner-AI/Pilsner.
  `Pilsner-Private` remains private and contains the development checkout.
- Public release `v0.2.0-beta.3` is published at
  https://github.com/Pilsner-AI/Pilsner/releases/tag/v0.2.0-beta.3 with the
  Linux x86_64 archive
  `pilsner-linux-x86_64-0.2.0-beta.3-1269e558.tar.gz` and SHA-256
  `295e28c7950864da47b6dd24cfb5e2616356d6c26182fee02ec6adbc4e6d4a3b`.
- The release notes are a full public launch announcement covering the Rust
  engine, providers, imports, self-hosting, Enterprise licensing, verification,
  documentation, and support links.
- `pilsner.app` is deployed with the public release catalog, the single-product
  Enterprise licensing message, the `@pilsner_ai` X link, and contact form. The
  latest Worker deployment is `5620cf13-00d6-4877-9b51-3a04bf9454ee`.
- Stable release qualification remains open: three parity rows are inventoried,
  and native-platform, external-integration, and commercial records are not
  complete. The public launch is a beta release, not a stable qualification.

## 2026-12-28 UTC: Claude non-prompting mode fix and current candidate

- Claude `bypassPermissions` and `dontAsk` launches no longer inject Pilsner's
  interactive permission transport, while native approval policy checks remain
  enforced. Seven focused Rust protocol tests pass.
- The disposable browser fixture now models Claude Bash and Monitor background
  calls. The task-row case passes, but the complete background/monitor suite
  still fails during Claude's authenticated stream lifecycle; the two web parity
  rows remain inventoried.
- Candidate `ab967d6d` packages successfully as a Linux x86_64 beta candidate
  with SHA-256 `fdd100eb5841d401ff9704d72a0ee26dca0e9dfd6e45c9dd83943084976a3f61`.

## 2026-12-28 UTC: current Claude real-provider qualification

- The Rust E2E host now seeds a disposable Claude provider with `bypassPermissions`
  and `plan` modes whenever `CLAUDE_TEST_BINARY` is supplied. App typecheck passed.
- Current Chromium task-list run passed the native Claude task-row case. The
  remaining six Claude background/monitor cases failed with provider-turn errors
  or missing `SPAWNED` replies. Current permission steering reached the Claude
  fixture but did not show a permission prompt within 180 seconds. See
  [current evidence](evidence/web-claude-current-20261228.md).
- `WEB-B5D48DC9BC9F` is verified by the current permission-steer browser run.
  `WEB-31C214469EF0` remains inventoried because its background/monitor cases
  intentionally exercise the non-prompting safety refusal.

## 2026-12-28 UTC: public presentation, Community snapshot and release candidate

- README polish now includes repository navigation, Rust-first/self-hosted
  badges, product screenshots and a complete [harness import guide](imports.md).
  The supported paths cover Paseo, T3 Code, Codex, OpenCode, Claude Code, Pi,
  Oh My Pi, ACP, Copilot, Muse and a generic JSON/JSONL transcript fallback.
- The current clean Community export from `19f02b429ec66fb5432333fe7267ca5215f4d8e9`
  contains 7,381 source files plus `SOURCE.sha256`. The independently checked
  snapshot from the immediately preceding presentation commit passed 7,380
  checksums, 29 manifests, the full Rust workspace and all 172 offline journeys;
  the latest export was verified as a parentless public snapshot
  (`b5937e486f9b0dc6855f2b44f0f163279a6259f9`).
- Website verification passed 58 public pages across five viewport widths and
  production analytics policy across 59 pages. The Linux candidate from the
  current commit passed package executable/legal checks with SHA-256
  `ce28d9232acafc28aa4e6d8ad56cf0e36dcb883883b279f75863af38a04ebf35`.
- The production verifier remains intentionally closed: three parity rows and
  current native, external-integration and commercial qualification records are
  still required.

## 2026-12-28 UTC: public presentation and multi-harness import

- Added the gold/brown Pilsner logo, desktop/mobile product screenshots and
  Rust-first product positioning to the repository README. The organization
  profile, logos and product screenshot were published to the public
  `Pilsner-AI/.github` repository.
- Added a bounded, read-only portable JSON/JSONL transcript importer for Claude
  Code, Pi, Oh My Pi, ACP/Copilot and Muse. Paseo snapshots, T3 Code SQLite
  projections, native Codex and native OpenCode imports remain available. The
  importer rejects incomplete turns, preserves source bytes and never starts a
  provider.
- Verification: `cargo fmt --all`; `cargo check --workspace --offline`; strict
  workspace Clippy with `-D warnings`; two focused daemon importer tests; and
  `tests/agent_import_cli_journey.py` all passed in isolated Meshify slots.

## 2026-12-28 UTC: release build and strict lint

- The seven executable Linux release build from commit `92cbf87c` passed
  executable and legal-file packaging checks. Strict workspace Clippy passed
  with `-D warnings` on the current source; the captured log is
  `clippy-current-ef7ed7a8.log` (SHA-256
  `8730ae657ef182759118edb62eb58987fa332dd62c2d4ad400a86f2b4b17d7a5`).
- The private beta asset was refreshed with archive SHA-256
  `3dbc1505b1677cf5ebb8375f183f75c39aa216add45cbd15cd9f29b8a002bc70`.
  A separate GitHub download was verified against the same digest.

## 2026-12-28 UTC: independent Community export

- The clean Community export from `a401dc72653aa64225652c1468d2ddd1ef4e2cb9`
  verified 7,368 source files, 29 manifests and 172 offline journeys. The
  complete rerun passed after an isolated retry of a transient Tailscale test
  timeout. See [evidence](evidence/community-current-a401dc72.md).

## 2026-12-28 UTC: native Hub trigger retry

- The Hub native trigger journey passed for Codex, Claude, OpenCode, Pi and
  OMP, including rejected steering, on commit `1cc803833d2f7b16e66b3d05383fbf4d2f711f1e`.
  The connector now allows a bounded 30-second cold-start observation window;
  the previous eight-second budget timed out under the current SSD build load.
  See [evidence](evidence/hub-trigger-native-current-20261228.md).

## 2026-12-28 UTC: Codex permission steer

- The complete Codex Chromium case passed with the disposable 0.172.0 CLI
  and loopback inference. It preserved the rejected plan, follow-up and
  answer order across reload. A direct RPC comparison confirmed the
  fixture bridge stays alive after mode discovery. See
  [evidence](evidence/codex-permission-steer-20261227.md).

## 2026-12-27 UTC: current beta candidate package

- Repackaged the current main commit `2bdb61eda1cb880b55a6e099bf8eaaf7b4e6ac0a`
  after Codex parity evidence landed.
- Archive SHA-256: `87d90136a7c0368dbf4b98cbbd14de66daf720ebe026c975f77bb967ad906778`.
- The production verifier reports five inventoried parity rows plus native,
  external and commercial qualification records still open.
- Evidence: [current candidate package](evidence/release-candidate-2bdb61ed.md).

## 2026-12-27 UTC: Codex browser parity closure

- The Rust host passed the real-Codex tool-call details and out-of-band goal
  clear journeys, one pass each, with the disposable 0.172.0 CLI and loopback
  model. The parity ledger now has 1,549 verified, 115 excluded and 5
  inventoried rows.
- Evidence: [Codex browser parity](evidence/codex-parity-20261227.md).

## 2026-12-27 UTC: candidate rebuilt after forge auth hardening

- Strict Rust workspace tests and Clippy passed after simplifying the GitHub
  App installation-token probe.
- Rebuilt the seven-executable Linux candidate from `4b595fbdb4836effe0c06b7ff176274a117dc322`.
- Archive SHA-256 is `aacd842fadb160519244eb110e8b5ecc7476d1e1b8bd9776397d3830247c6b56`.
- Packaging now prefers the canonical `/srv/meshify/.meshify-work` mount inside
  the launcher, preventing writes through the read-only `/srv/meshify-work`
  alias.
- Evidence: [candidate package](evidence/release-candidate-4b595fbd.md).

## 2026-12-27 UTC: real GitHub auto-archive qualification

- The current Rust host passed the real GitHub merge/archive/restore journey:
  one pass, zero failures. The temporary repository, branch, PR and checkout
  all used the Meshify volume; the workspace archived after refresh, restored,
  and remained active after the merged status was rechecked.
- The forge client recognizes GitHub App installation tokens through a scoped
  repository API probe when `gh auth status` has no user identity.
- Evidence: [real auto-archive](evidence/auto-archive-real-20261227.md).
- The ledger now reports 1,547 verified, 115 excluded and 7 inventoried rows.

## 2026-12-27 UTC: release-mode workspace verification

- `cargo test --locked --release -p pilsner-workspaces` passed 29 library
  tests, 50 integration tests and doc tests with zero failures.
- The run used `/srv/meshify-work/build/pilsner/target` with incremental
  compilation disabled after reclaiming disposable debug artifacts from the
  Meshify volume.
- Evidence: [workspace release tests](evidence/workspaces-release-tests-20261227.md).

## 2026-12-27 UTC: current beta candidate rebuild

- Rebuilt the Linux candidate from `cb09612c`; the seven-executable archive
  passed executable and legal-file smoke checks.
- Archive: `/srv/meshify-work/build/pilsner/release/pilsner-linux-x86_64-0.2.0-beta.3-cb09612c.tar.gz`.
- SHA-256: `19e212e529808f780ac97c0b5ddec58f8d0ee374d3106db19c3edc5e1758e032`.
- The manifest remains non-publishable because eight parity rows and the
  native, external-integration and commercial qualification categories remain
  open.

## 2026-12-27 UTC: current Changes pane qualification

- The current Rust-backed Chromium Changes pane suite passed 67 of 69 cases
  with two intentional Rust subfolder-scope skips and no failures. The focused
  transfer case passed branch push and upstream recording as well.
- The E2E worker now creates SSD-rooted worker homes with private `0700`
  permissions, allowing all dynamically spawned fixtures to stay on the
  Meshify volume.
- Evidence: [current Changes qualification](evidence/browser-changes-current-20261227.md).
- The ledger now reports 1,546 verified, 115 excluded and 8 inventoried rows.

## 2026-12-27 UTC: usage bound CI validation

- GitHub Actions run `52132636919` passed route, core and result for the
  Antigravity output-bound repair. Browser, Community, package and private
  jobs were correctly skipped by path routing.

## 2026-12-27 UTC: Antigravity usage bound repair

- Fixed a runner-only race where oversized Antigravity CLI output could be
  reported as a generic command failure when the producer inherited stdout.
  The bounded reader now returns the explicit 1 MiB refusal immediately.
- The full usage library suite passed 21 tests, and the regression repeated 20
  times in isolated SSD slots. See
  [usage bound evidence](evidence/usage-antigravity-limit-20261227.md).

## 2026-12-27 UTC: CI regression repair validated

- GitHub Actions run `52128774941` passed route, core and result on `bb143aa8`.
  The selected path was documentation/core-only; browser, Community and
  package jobs were correctly skipped by routing.

## 2026-12-27 UTC: Android Metro dependency repair

- Rebuilt the ignored `@getpaseo/highlight/dist` output in the guarded SSD
  slot with `npm run build:highlight`.
- A fresh Metro start reached `packager-status:running` without the prior
  highlight resolution error. The Android emulator exited before pairing
  could be rerun, so no pairing qualification is claimed.
- Evidence: [mobile pairing dependency repair](evidence/mobile-pairing-dependency-fix.md).

## 2026-12-27 UTC: desktop and native keyboard parity closure

- Qualified the native keyboard source contract: 29 native/routing unit tests,
  16 app configuration tests and one Chromium DOM-source test passed from the
  current checkout. Physical device qualification remains separate.
- Qualified the Xcode editor-target contract: the registry/runtime suite passed
  34 tests, including workspace/project/Swift-package discovery and macOS
  `open -a` argument construction. The evidence uses a fake macOS runtime and
  does not replace native macOS qualification.
- The ledger now reports 1,545 verified, 115 excluded and 9 inventoried rows.

## 2026-12-27 UTC: upstream vendor deployment scope

- Marked the frozen Paseo EAS mobile-build and npm Trusted Publishing setup
  headings as excluded from Pilsner's independent distribution. The rationale
  is recorded in [upstream deployment exclusions](evidence/upstream-deployment-exclusions-20261227.md);
  Pilsner uses local native packaging and its own Community export path.
- The ledger now reports 1,543 verified, 115 excluded and 11 inventoried rows.

## 2026-12-27 UTC: beta 3 CI regression repairs

- The web workflow's release-notes check now passes with the workspace package
  version aligned to the current `0.2.0-beta.3` changelog. Bundled English and
  Chinese notes were regenerated and verified with `--check`.
- The Community indexer rename test now keeps a bounded 10-second timeout for
  notification and Git metadata refresh under runner load. The full six-test
  indexer suite passes locally in the SSD slot.
- Changes are pushed to `7f9df796`; the current GitHub Actions run is
  `52125298520`. Candidate packaging from this commit produced
  `pilsner-linux-x86_64-0.2.0-beta.3-7f9df796.tar.gz` with SHA-256
  `2f73bd342f89a8c175e1b8f5154957c7145a7b681080eb83c4218617f84d9bcc`.

## 2026-12-27 UTC: configured Git executable and local transfer safety

- Rust branch transfers now carry the validated Forge Git executable through
  push and pull instead of falling back to an unrelated `PATH` binary.
- Transfer safety inspection retains the effective-config refusal boundary; the
  Rust browser fixture now supplies an isolated empty global/system config.
- The daemon-level `checkout_remote_journey.py` passed exact transfers,
  trust refusal, divergence refusal, local-edit preservation and lost-reply
  replay after the fixture switched to its configured Git wrapper.
- The remote-sync unit suite (6 tests), strict Clippy for the affected crates,
  and the two focused Rust-host Changes browser cases passed. See
  [Changes Git transfer qualification](evidence/changes-pane-git-transfer-20261227.md).

## 2026-12-27 UTC: desktop ARM64 translation evidence

- The ARM64 translation detector passed its four focused cases for non-macOS,
  Electron-reported translation, `sysctl` fallback and missing `sysctl`
  support. The parity ledger promotes `DESKTOP-C9A6DB982916` to verified.

## 2026-12-27 UTC: React DevTools production policy

- The automatic external React DevTools CRX bootstrap is explicitly excluded
  from the packaged product because it downloads an extension, rewrites its
  scripts and grants file access at runtime. The parity ledger records the
  exclusion with desktop-229 evidence.

## 2026-12-27 UTC: SSD release staging guard

- `scripts/release_candidate.py` now prefers `/srv/meshify-work/build/pilsner`
  and falls back to the legacy Meshify path only when the SSD root is absent.
  The packaging test passes, and the production invocation now reports the
  real 13-row parity plus native, external-integration and commercial blockers.

## 2026-12-27 UTC: beta 3 pairing and Metro hardening

- The pairing QR tile now uses the available sheet width with a 224px cap;
  the focused Rust-host browser journey passed at 320px by 568px.
- Metro warmup skips only 404s from optional lazy chunks while keeping the
  entry bundle strict; its four readiness tests and app typecheck passed.
- Published private prerelease `v0.2.0-beta.3` from `85399452` with archive
  SHA-256 `aeb0bb60d45942f4fed66b503c64a4284afe5df0ed48a2c1203939aa62d5bc25`.
- Refreshed `enterprise-host/Cargo.lock` for beta.3; locked dependency
  metadata now resolves the managed-host workspace again.

## 2026-12-27 UTC: beta publication and burst-contract repair

- Corrected `stream_burst_journey.py` to treat Codex `turn/completed` as the
  normalized durable `completed` row. The focused journey now passes with 768
  exact deltas, native boundaries, live order and cold resume.
- Built the seven Linux release executables from `5d649dca` under the SSD
  target, verified the archive, and published private prerelease
  `v0.2.0-beta.2`. Archive SHA-256 is
  `96d657ebad88ce79167e1d7020367e3dd69d2041f6232da5d4700375928d6d66`.
- The beta is explicitly non-stable while 26 parity rows and native,
  external-integration and commercial qualification records remain open.
- Refreshed `enterprise-host/Cargo.lock`; locked metadata now resolves the
  managed-host workspace for dependency submission.
- Fresh Community export from `7a110924` contains 7,368 allowlisted files;
  all `SOURCE.sha256` entries verified in the SSD export directory.

## 2026-12-27 UTC: scoped Claude history and provider recovery

- Schema 34 upgraded the frozen 3f8d02bf host and restored the preceding
  backup using the older executable. The identity and creation receipt
  remained stable. The 0e433506 host passed seven provider child tests,
  the Claude permission and MCP voice journeys, formatting and strict
  Clippy. The client rebuilt and typechecked (`host-239.log`, `web-239.log`).
- [Claude](evidence/claude-loopback-231.md) recovered approved and denied
  plans and the four-section child report across daemon restart.
  [Pi](evidence/web-231-pi-rewind.md) preserved real tool-written bytes.
  [Kimi and Hoplite](evidence/web-234-acp-vendors.md) used their real CLIs
  with an isolated local model and catalog. The targeted OpenCode refresh
  passed all three formerly failing browser scenarios (`real-provider-238.log`).
- [Android camera](evidence/mobile-231.md) checks established preview clipping,
  not successful live QR redemption. [Electron](evidence/desktop-240.md)
  rejected a held snapshot after a reload at the same URL.
- Export fd63cc6d passed 172 journeys and 7,345 checksums (`community-234.log`).
  [GitHub run 52059502891](https://github.com/Pilsner-AI/Pilsner-Private/actions/runs/52059502891)
  passed all seven jobs. The 8c51abd3 Linux archive passed rehearsal
  signing and verification (`signer-rehearsal-239.log`).

## 2026-12-27 UTC: migration ownership, native rewinds and checkout authority

- [Legacy workspace migration](evidence/legacy-ownership-231.md) passed the two
  Chromium cases including the legacy JSON import, restart and a third
  same-directory workspace. The original profile remained unchanged.
- [Codex](evidence/codex-loopback-222.md) wrote a tracked file via its real
  native tool, kept it across rewind and resumed the expected history.
  [OpenCode](evidence/web-227-opencode.md) restored both files and history
  and refused a newer manual edit. The second integrated OpenCode case
  refused restoring over a nested checkout without changing the session.
  Both use loopback inference and isolated vendor profiles.
- [Named remote transfers](evidence/browser-changes-230.md) and the
  [desktop watchdog](evidence/desktop-229.md) passed focused checks.
  The integrated workspace passed strict Clippy, the import, rewind and
  forge journeys, and client typechecking (combined-232.log, rewr-233.log,
  native-rewind-233.log and types-234.log).
- GitHub Core 160964301869 and the independent export 51a927e1 reached
  the same outdated OpenCode argv assertion. The corrected provider-log
  journey passed on the unchanged exported executable (frozen-233.log).
  The ff7814fa dependency graph was submitted by run 52057983487.

## 2026-12-27 UTC: beta assembly and native session recovery

- The beta at 3234b1d9 passed 1,095 Rust tests (50 ignored), formatting
  and strict workspace Clippy (`host-beta-228.log`). Five locked graphs
  resolved offline. See [the Linux archive](release-readiness.md).
  The isolated bcdfe7a7 export passed 171 journeys with an unchanged set
  of 7,338 checksums and 29 independent manifests (`community-226.log`).
- The offline signer refused a changed digest, signing identity, clock
  rollback and an unqualified release. Four private tests and strict
  Clippy passed (`signer-tests-229.log`). The release CLI accepted the
  exact candidate envelope. No production release key was used.
- Chromium passed nine settings and help cases, including switching the
  already loaded offline notes to Simplified Chinese. The app typecheck
  and 51 notes and native version tests passed (`beta-notes-228.log`,
  `web-check-228.log`). A direct Expo export reused the old compiled
  client; rebuilding the client first restored automatic Observe
  recovery in 819 ms (`web-relay-229.log`).
- [Codex rewind](evidence/codex-loopback-222.md) displayed one fresh
  reply on the same socket in three runs. The third later exposed a
  separate delayed archive response. [OpenCode](evidence/web-227-opencode.md)
  passed both real CLI/browser cases. The new CLI journey verified
  checkout boundaries, no prompt, restart receipts and incomplete or
  mixed history refusal. Strict Clippy and typechecking passed
  (`opentest-230.log`, `types-opencode-229.log`).
- [Android drafts](evidence/mobile-227.md) suggested files before provider
  selection and retained the keyboard after insertion. [Electron](evidence/desktop-228.md)
  refused access after guest re-registration without a new selection.

## 2026-12-27 UTC: delegated execution, reconnect and renewal

- [Same-host delegation](evidence/delegation-220.md) passed three journeys,
  30 host storage cases, three policy cases, recovery and strict Clippy
  (`delegation-combined-225.log`). The integrated browser run passed 17
  cases, skipping the legacy JSON migration. [Two browser cases](evidence/browser-local-delegation-223.md)
  use the actual parent grants across projects. [Settings and ACP](evidence/browser-settings-acp-225.md)
  passed eight cases, including historical host compatibility.
- The [Stripe sandbox renewal](evidence/stripe-sandbox-20261226.md) passed
  through signed delivery and offline revision three. Unresolved payments
  cannot strand later invoices across reconciliation worker restarts.
- The [terminal probes](performance.md) now distinguish raw echo, DOM,
  callbacks and actual Chromium pixels. Both 600-byte browser journeys
  passed. Repeated pixel comparisons did not qualify a renderer change.

- [Self-hosted relay recovery](evidence/relay-deployment-221.md) restored the
  same Observe conversation after a real Rust relay restart. Chromium showed
  fresh output without user action, and owner revocation cleared the view.

## 2026-12-27 UTC: host upgrade, paired-host recovery and public notes

- Strict workspace Clippy and the full Rust workspace suite passed at the
  migration integration (1,093 passed and 50 ignored, host-integrated-222.log).
  The schema 21, 27 and 29 fixtures use the real historical migrations.
  The focused run passed 29 host, three tool policy and three backup cases.
  [Startup recovery](evidence/restart-recovery-219.md) and paired policy
  checks also passed. The 32 to 33 binary upgrade and restore preserved
  host identity and the operation receipt (integrated-221.log).
- GitHub run 52051232886 exposed the old schema 21 fixture and the plain
  directory PR status response. Fixes fd908a45 and 5b25efbb passed locally.
  The frozen client, six forge reads, no tool calls for plain and nested
  folders, four refresh checks and strict Clippy passed (forge-fix-224.log).
- See [Changes](evidence/browser-changes-and-forge-200.md),
  [picker](evidence/workspace-picker-219.md),
  [waiting, model and restart](evidence/browser-wait-model-restart-209.md),
  [scripts and schedules](evidence/workspace-controls-221.md),
  [Android](evidence/mobile-221.md) and [desktop](evidence/desktop-220.md).
  The browser's restart helper preserves the independently owned terminal
  worker. The reconnected page showed the repaired state twice without reload.
- [Public website](evidence/site-release-223.md): bilingual notes, verified
  channel selection and 77 production checks. [Dependency review](evidence/dependencies-220.md)
  records the Linux signature audit. The website shipped without binaries.
  Hub schema 27 separately passed
  46 PostgreSQL tests with backup and restore (postgres-218.log).

## 2026-12-27 UTC: local child delegation

- The bundled MCP created a linked child in another trusted workspace on the
  same host and delivered its completion notice to the parent. The synthetic
  journey checked scope denial, credential redaction, revocation, detach and
  archive. See [configuration and verification](evidence/delegation-220.md).
  A follow-up gated queued notices before claim, verified refusal after
  revocation or workspace archive, and checked that restart and receipt replay
  did not revive them. The same fixture exercised launch proof expiration.

## 2026-12-27 UTC: session recovery, host routing and native controls

- GitHub run 52044372131 on `f6bb0528` passed all ten jobs, including the
  public export, browser, packages and the four private workspaces. The App
  reported zero open security alerts and twelve pending dependency PRs.
- The independent Community export at `25fe843f` passed the locked Rust
  suite and all 168 journeys with 29 independent manifests. All 7,306 checksums
  matched before and after. The next export, `940cd6c0`, passed 169 journeys
  including native approvals, the locked suite and all 29 manifests. All
  7,317 files matched before and after. See `community-210.log` and
  `community-215.log`.
- [Creation](evidence/browser-creation-recovery-200.md) and
  [archive recovery](evidence/browser-archive-recovery-200.md) passed 35
  Chromium checks together with one plugin skip on an immutable host copy
  (`creation-recheck-216.log`). The integrated renderer passed 21
  directory, Explorer and archive cases (`workspace-check-217.log`).
  [Settings](evidence/settings-browser-213.md) and
  [workspace actions](evidence/workspace-controls-213.md) cover the duplicate
  CodeMirror and drag context fixes. [Chat](evidence/browser-chat-and-notifications-200.md)
  includes active and paused queue preservation, notification delivery,
  viewed chat retention and host-generated turn markers.
- [Provider controls](evidence/provider-browser-215.md) include old and new
  Codex versions, compact speed choices, all 16 context meter cases across
  runs, cached account isolation and reload. The 137 daemon library and six
  mock stream checks passed (`usage-scope-217.log`), as did app type checking
  and four [paired, restart and provider](evidence/paired-route-compression-20261227.md)
  browser cases (`app-types-217c.log`, `direct-paired-217.log`).
- Hub schema 27 passed 46 PostgreSQL checks including backup/restore
  (`postgres-215.log`). Six [native launch and steering](evidence/hub-trigger-native-20261227.md)
  cases, four storage checks, 93 Hub tests and six dispatch/paired tests
  passed. Strict Clippy passed after naming the native settings type.
  Managed host passed six tests and strict Clippy with the updated lock.
  See `hub-native-214.log`, `native-lints-215.log` and `managed-214.log`.
- Chromium at 1440x900 measured 34 ms p95 and 391.7 ms p99 to the DOM with
  20 simultaneous host streams. All 2,300 deltas and 150 numbered echoes
  matched. See `terminal-browser-215.json`. This is not a screen presentation
  measurement. The release archive at `ac4c087d` passed all four signed
  fixture checks and reproducibility; see [release readiness](release-readiness.md).
- The static site passed checks on five widths, analytics/privacy on 59
  pages, and stable/beta catalog selection at 390 and 1440 px
  (`site-integrated-214.log`). Synthetic downloads were not deployed.

## 2026-12-27 UTC: Hub dispatch, app discovery and paired-host recovery

- The schema-26 Hub ran 43 isolated PostgreSQL tests and the two-step
  schema-21 backup and restore drill (`pg-204.log`, `integrated-hub-206.log`).
  The v5 upgrade retained 520 revisions without inventing reply permissions
  or session targets. Branch-off, existing-branch and PR checkouts passed
  with scoped local grants. All three Hub browser suites passed after
  checking the replay HTTP result independently of its UI (`hubui-211.log`).
  See [worktrees](evidence/hub-trigger-worktree-188.md) and
  [audience and Form](evidence/hub-trigger-form-188.md).
- The Community run at `f4fe6358` exposed a stack overflow during a nested
  WebSocket handshake. Direct dispatch of paired reads and queues passed
  on the default test stack, including removal and revocation policy.
  The next export at `70cc78e1` passed the locked Rust suite but failed
  a separate timing check in the Hub revocation fixture. The receiver
  now verifies the local pause before applying each remote mutation;
  both frozen clients passed (`revocation-210.log`). A fresh independent
  export at `25fe843f` passed with 7,306 source files.
- [Project search and draft handling](evidence/workspace-picker-206.md)
  passed 22 picker and persistence cases plus the draft and host-selection
  scenarios. [Help](evidence/app-help-205.md), [desktop selection](evidence/desktop-browser-210.md),
  [running indicators](evidence/browser-status-200.md) and the
  [archived chat fix](evidence/browser-archive-selection-200.md) have
  individual evidence. The two archive-undo scenarios passed in the later rerun.
- Four release-profile terminal runs compared `0e08456c` with the original
  renderer. The xterm write-to-commit p95 fell from 11.2-26.7 ms to 0.1 ms
  under concurrent load, with 600 exact inputs. End-to-end latency during
  1,004 agent messages remained 294-373 ms p95. See `terminal-latency-206`.
  The packaged timing change passed 52 browser tests and 40 unit tests.

## 2026-12-27 UTC: recovery, diff scrolling and provider compatibility

- Independent export `f1cefa34` passed 29 manifests, the locked Rust suite and
  160 offline journeys. Its 7,289 source files matched before and after
  (`community-196.log`). The schema 31 to 32 rehearsal then upgraded a live
  fixture and restored its pre-upgrade backup with the previous binary.
  Both paths retained the original host and operation receipt. See
  `upgrade-31-32-199.log` and `retire-integrated-198b.log`.
- [Recoverable project removal](evidence/project-confirmed-removal.md),
  [retained worktrees](evidence/retained-worktree-browser-recovery.md)
  and [setup streaming](evidence/workspace-setup-streaming-rust.md) have
  focused browser and Rust coverage. Restart log rotation now finishes its
  final record under the home lock. Five 256-byte rotation runs and the
  replacement journey passed (`log-restart-199.log`).
- All four [diff performance cases](evidence/diff-scroll-199.md) passed.
  [Android UI and PNG persistence](evidence/mobile-187.md), [composer](evidence/mobile-188.md)
  and [Usage](evidence/mobile-189.md) record which emulator checks ran.
  The protocol and SDK suites passed 1,212 and 486 cases in `client-full-200.log`.
  [Wire evidence](evidence/wire-remaining-188.md) distinguishes live provider
  notices from decode-only compatibility and detached declarations.
- [Hub links](evidence/hub-trigger-reply-links-188.md), [options](evidence/hub-trigger-native-options-188.md)
  and [named directory targets](evidence/hub-trigger-named-target-188.md)
  passed integrated connector, Hub and browser checks (`hub-full-200.log`).
  The ledger now records 1,422 verified, 139 inventoried and 108 excluded.

## 2026-12-27 UTC: compatibility, setup and local recovery

- [Browser and host](evidence/browser-host-194.md): 19/19 Chromium cases passed on the new production export with four historical server packages. Reconnect preserved the chat and terminal. Both client suites passed 157 tests. Replica persistence passed 144 tests and the original browser budget. Burst terminal latency and throttled diff scrolling remain open.
- Hub setup now offers a retry and the connector can publish permitted choices without claiming work. All seven setup, onboarding, run, execution, reply, steering and recovery journeys passed with strict CLI and connector Clippy. See `wizard-test-194.log`. GitHub run 52034715027 and Community export 194 both exposed the obsolete staged-deletion refusal. At `f1cefa34`, seven discard tests and the wire recovery journey passed, including restoration of the index. Export 196 is running.
- Packaged Linux [browser](evidence/desktop-browser-viewport-188.md), [window](evidence/desktop-window-appearance-188.md), [attachment](evidence/desktop-managed-attachments-188.md), [login shell](evidence/desktop-login-path-188.md), [CLI](evidence/desktop-cli-188.md) and [SSH](evidence/desktop-ssh-188.md) checks passed together in `desktop-integrated-197.log`. The broker tests and strict Clippy passed. [Android pairing](evidence/mobile-184.md), [Markdown](evidence/mobile-185.md) and [folding](evidence/mobile-186.md) passed on emulators.
- The ledger has 1,405 verified, 159 inventoried and 105 excluded items. [Fork](evidence/web-195.md), [shimmer](evidence/web-194.md) and [launch drafts](evidence/web-196.md) have independent browser reports.

## 2026-12-27 UTC: deployment, trigger execution and rendering

- [Standalone launch passwords](evidence/launch-password-185.md) passed the foreground, background, PTY, synthetic provider, rotation and replacement checks. All 137 integrated daemon unit tests and targeted strict Clippy passed.
- [Hub replies](evidence/hub-trigger-replies-20261227.md) now enforce per-execution counts and required delivery. The scoped connector restored an archived workspace and resumed the same agent. Six selected PostgreSQL suites plus backup/restore on schema 23 passed. [Connected catalogs](evidence/hub-trigger-catalog-20261227.md) passed 29 targeted SQLite tests, five PostgreSQL suites and backup/restore. The CLI checks for project deployment, export, manual runs and provider controls passed with reported choices (`project-186.log`, `exports-186.log`).
- [Chromium](evidence/browser-perf-185.md) exercised real timing hooks and measured the 400-agent directory. [Compact Git and tabs](evidence/web-184.md), [Changes](evidence/web-186.md), [Mermaid](evidence/web-187.md), [creation](evidence/web-188.md) and [mode cycling](evidence/web-189.md) have separate reports. The ledger records 1,376 verified, 188 inventoried and 105 excluded.
- The export at `d2b6855b` reached a paired route fixture failure after the Rust suite. The fixture now verifies SIGSTOP delivery and fills the queue with remote reads instead of locally answered pings. Five consecutive runs passed (`route-queue-185.log`). Requalify with the catalog changes at `8d4480cf`.

## 2026-12-27 UTC: Android Add project footer

- [Android 16 emulator evidence](evidence/mobile-183.md) confirms the
  Add project footer stayed clear of the three-button navigation bar
  during keyboard transitions. The installed development APK did not
  show a relay pairing QR, so that check remains open.

## 2026-12-27 UTC: workspace recovery and deployment checks

- The Rust daemon omitted the workspace ID from the agent archive refresh on restore. An isolated client reproduced the missing event after reconnect. With `d2b6855b` the complete pinned host contract and strict daemon Clippy passed (`archive-restore-184.log`). Both sockets receive the same change; a separate, previously archived agent stays archived. The stopped Tailscale fixture also passed without probing the workstation.
- [Project grouping](evidence/web-182.md) passed twelve delayed navigation and cross-host cases, plus both pinned codecs. [Archive recovery](evidence/archive-182.md) preserved mixed Git state across collision and restart. [Permission resolution](evidence/wire-182.md) reached both client revisions. The integrated application typecheck passed in `app-integrated-182b.log`.
- [Startup and sidebar](evidence/web-183.md) qualified thirteen complete Chromium specs. [Android](evidence/mobile-182.md) passed image preview, keyboard containment, file autocomplete and cold draft recovery on an existing development APK. The ledger now has 1,356 verified, 208 inventoried and 105 excluded rows.
- Hub [trigger continuation](evidence/hub-trigger-continuation-20261226.md) passed 89 SQLite and 37 PostgreSQL checks including backup and restore. Live third-party delivery remains separate.
- The Linux candidate at `a13806a6` is recorded in [release readiness](release-readiness.md). A signed test update exercised installed CLI and authenticated terminal worker at 0.90.1, 0.90.2 and rolled back 0.90.1 (`signed-update-182.log`).

## 2026-12-26 UTC: Stripe signed delivery

The full [sandbox journey](evidence/stripe-sandbox-20261226.md) passed with
CLI-forwarded signed invoices and real test-mode Checkout. The receipt, issuer,
offline verifier and account agreed on both paid revisions. The dedicated
test subscription was marked for cancellation at the end of the paid term.
The test profile cannot create a clock. Separate billing and issuer fixtures
passed early renewal, late delivery, retry and enrollment checks.

## 2026-12-26 UTC: integration 181

- GitHub job 160851215783 at `1eb339a1` passed 7,261 checksums before and after the build, 29 independent manifests, the Rust workspace suite and all 156 offline Community journeys. Core, management, managed host, issuer and billing passed. Browser CI caught a preview cleanup typing error. The corrected attachment test passed both Chromium cases and the integrated app typecheck.
- A local export caught a transient lock conflict during partial skill publication. The config guard now unlocks explicitly on drop. A regression holds a duplicate descriptor over two edits; both the regression and partial publication passed in the 136-test daemon suite. Strict Clippy passed for the CLI, daemon, workspace and bridge.
- [Explorer](evidence/web-181.md) passed 8/8 in Chromium. The new explicit folder confirmation moves the tree to the host's private trash with a receipt on Linux. A cancellation sends no mutation. The guarded Rust workspace and bridge tests passed 104 cases; client and protocol passed 330. [Recovery](recovery.md) describes restoration.
- [Settings](evidence/settings-181.md), [keyboard and browser input](evidence/keys-180.md) and the [release rehearsal](evidence/deploy-180.md) record their respective verified surfaces and remaining gaps. The aggregate ledger has 1,327 verified entries, 237 open and 105 excluded. The rehearsal did not publish.

## 2026-12-26 UTC: integrated desktop, browser and host qualification 180

- The fresh Electron overlay passed 16 Linux package smokes. Desktop focus suites passed 504 tests with one skip. See [desktop evidence](evidence/desktop-180.md) for platform and sandbox limits.
- Both frozen clients passed 23 wire checks. Codex compaction now survives a history read, and ACP transport availability is evaluated independently of private header redaction. See [wire evidence](evidence/wire-180.md).
- The initial [browser run](evidence/web-180.md) qualified nine entire spec files, including consecutive turns and prompt queues. The daemon now exposes a missing-file response to the authorized download origin only; live file collisions return the conflicting name.
- The 12 [state checks](evidence/state-180.md) include Chromium transaction aborts, restart and schedule history, and exact-provider MCP tool filtering. Added the provider catalog journey to Community export and offline execution.
- [Daemon tests](evidence/host-180.md) passed for configured voice providers and the trusted proxy bootstrap. The rebuilt CLI passed the deployment, download and remote transfer journeys and the Tailscale regression under umask 022. The updated ledger has 1,269 verified, 295 open and 105 excluded entries.

## 2026-12-26 UTC: source recovery, identity and Git isolation

- Core job 160834262159 in Actions run 52017579340 verified all 7,559 distinct Git blobs at `0b9e4b15`. The path filter skipped browser and Community. Dependency workflow 52020479941 reused all 7,559 blobs, resolved Community (459 packages), management (381), managed host (445), billing (196) and issuer (196), and successfully submitted the snapshot for that same commit. The repository had zero open Dependabot alerts at review.
- The dedicated Docker engine passed the storage check. Keycloak 26.4.7 passed all eleven Chromium/HTTPS checks in `enterprise/tests/keycloak_sso.mjs` with the Enterprise release binary, including OIDC, SAML, SCIM subject mapping and session invalidation. The realm and users were disposable. Log: `keycloak-180.log`.
- An unrelated credential helper and URL rewrite in a disposable home reproduced four failures in the five remote transfer tests. All five passed after isolating the Git config for unit-test commands. `tests/checkout_remote_journey.py` separately verified that the release daemon refuses both push and pull with an unsafe global configuration, then transfers the exact branch after its removal.

## 2026-12-26 UTC: release transfer and billing corrections

- `5d3d0824` replaced the runner's single-shot codeload transfer with a
  resumable, range-checked archive downloader. The first remote attempt
  exposed chunked `IncompleteRead` failures; `cf137e12` now preserves those
  partial bytes and resumes from the exact offset. Four local regression tests
  cover interrupted, chunked, corrupt-partial and URL-validation paths. The
  runner retry is active in Actions run `51964371305`.
- `0bf2733a` advances a paid entitlement when Stripe confirms a plan change
  with a later expiration and unchanged machine quantity. Billing unit,
  payment fixture and strict Clippy checks pass. The monthly-to-annual
  regression is now recorded in `commercial/billing/src/lib.rs`.
- The production verifier remains intentionally closed: parity has 1,183
  verified, 381 open and 105 excluded rows; native Windows/macOS/iOS/ARM64,
  external customer integrations and complete commercial qualification still
  lack current-commit evidence. No production artifact has been published.

## 2026-12-26 UTC: independent build and application recovery

- `b029e0c8` passed 7,232 checksums and exact-file verification before
  and after the build, 29 independent Cargo manifests, the full Rust
  suite and 153 offline journeys. See `community-160-b029e0c8.log`.
- `host-162-integrated.log` passed formatting, strict workspace Clippy,
  all 134 daemon library tests and five integrated journeys: native Claude
  fixture, host configuration, structured timeline, MCP permissions and
  reload. Both frozen codecs passed in `wire-161-metrics.log`.
- [Browser and timeline](evidence/chat-desktop-162.md), [plan decisions](evidence/browser-permission-159.md),
  [mobile rendering and relay](evidence/android-20261226.md) and
  [scoped browser proxy](evidence/desktop-browser-proxy-20261226.md) now
  include reproducible checks. Both web exports passed size and TS checks.
  The reviewed inventory contains 1,183 verified, 381 open, 105 excluded.
- GitHub App inspection found no open security alerts. The self-hosted
  runner failed at source transfer for core and Community on `592104ba`
  before invoking the build. See CI run 51914995339.
  Run 51923051614 also reached the runner and failed during the source
  checkout fallback: Git's 75-second missing-blob fetch timed out while
  populating the new cache. The isolated SSD recovery suite passed cold,
  corrupted, symlink, warm, sparse and pull-request cache cases
  (ci-165-full.log), but the remote cache remains unpopulated.

## 2026-12-26 UTC: host recovery, desktop and mobile

- The independent export at `ffadfcb7` passed 7,164 source checksums,
  29 independent manifest checks, Rust tests and all 151 offline journeys
  (`community-156b-ffadfcb7.log`). Diagnostics no longer count an internal
  push receiver as an authenticated client.
- Chromium passed 79 cases, skipping one plugin test in
  [the integrated run](evidence/browser-rust-20261226.md). Both pins
  accepted [terminal input](evidence/flags-terminal-20261226.md) and
  [timeline creation and completion](evidence/timeline-lifecycle-wire-20261226.md).
  The host run passed 122 daemon, 93 storage and five Mock tests. A rejected
  upgrade leaked a fixture socket; the corrected Hub rerun exited cleanly.
- [Hub execution](evidence/hub-execution-wire-20261226.md) now validates
  the precise worker, lease and workspace. Renewal and reconnect have
  separate regressions. The PostgreSQL baseline passed 34 cases and two
  backup/restore checks (`hub-execution-operational-156-postgres.log`).
- [Android](evidence/android-20261226.md) now uses the Rust relay registry.
  The [desktop broker](evidence/browser-host-broker-20261226.md) accepted
  only the ticket-bearing socket. Desktop and mobile checks used isolated data.

## 2026-12-26 UTC: Android interaction and browser coverage

Five Android scenarios passed on the offline emulator, including the tablet
navigation bar and opening a filtered file with the phone keyboard active.
Eight more complete browser files passed. See the Android and browser
evidence records below. The ledger now has 995 verified entries. A separate
broad browser run missed three deadlines; its targeted rerun passed.
The corrected checkout hunk assertions passed the two policy checks,
history journey and ten pinned Git codec checks. The earlier e38d4113
export stopped on that assertion during workspace tests.

## 2026-12-26 UTC: Android, terminal replay and workspace recovery

- [Android emulator evidence](evidence/android-20261226.md) covers a release-mode
  development install, authenticated direct access, software keyboard, a
  synthetic reply after restart, native Bash output and terminal reattachment.
  The command-line terminal replay journey verified a real PTY mode query and
  both pinned xterm client decoders. No physical device or production signature.
- [Browser evidence](evidence/browser-rust-20261226.md) adds 30 full files
  and the provider progress and clear frames. The host preserves creation time
  on replay and records status entry separately from title or metadata edits.
  `storage-155-recency.log` and `storage-155-times.log` cover 93 library,
  four directory and 28 host cases. The legacy/modern two-socket journey passed.
- `rust-155-assembled.log`: 121 daemon unit tests, five integration cases
  and strict Clippy passed. Type checking and the optimized web export passed;
  all 83 exported files are below the per-file size cap.
- The a6b32364 Community export had an onboarding timeout and a paired
  agent-list failure. The former passed on retry. The latter passed alone
  and in four additional runs on the updated host (`paired-155-recheck.log`).
  Neither original failure has a confirmed cause. A fresh independent build
  from e38d4113 passed 7,160 checksums and 29 workspace manifests.
- GitHub reported no open alerts after a6b32364. Runner download failures
  affected checkout and the artifact action. Ten route tests passed after
  separating sparse and full worktrees. `graph-155-all.log` and
  `graph-155-verify.log` verify five resolved Cargo manifests, byte-exact
  graph transfer and rejection of a wrong revision, corruption and oversize.

## 2026-12-26 UTC: Linux packaging, purchase and recovery

- The [hosted Stripe sandbox journey](evidence/stripe-sandbox-20261226.md)
  covered paid two- and three-machine revisions through offline import.
  Real vendor webhook delivery and accelerated renewals remain unverified.
- The [web and desktop cases](evidence/browser-rust-20261226.md) include 14/14
  setup scenarios, a clean dependency install, packaged profile separation
  and a draft surviving a real local daemon restart.
- The [Hub event fixtures](evidence/hub-trigger-qualification-20261225.md)
  now include signed Slack, Discord and Linear receipts. Hub schema 22 passed
  34 PostgreSQL cases. `hub-backup-153-postgres.log` separately covers a
  version 21 dump, restoration, migration, receipts and leases.
- `signed-update-release-153.log`: four tests passed. The real CLI and
  terminal worker ran after both installations and rollback. The synthetic
  signed versions contained one optimized executable revision.
- `host-153-package-fixtures.log`: all seven release CLI checks passed.
  `host-154-integrated.log` repeats MCP opt-out on the rebuilt debug binary,
  verifies same-scope device rotation and exercises signed updates and SQLite
  backup. An earlier build started before the install dependencies arrived
  and its stale binary did not understand the new option.
- `wire-153-timeline.log`: canonical, projected and live Rust messages passed
  both pinned Paseo client codecs for user and assistant messages, reasoning,
  thread start and notification delivery, including restart and cursor checks.

## 2026-12-26 UTC: integrated host, Hub, identity and web checks

The `v0.1.0` GitHub artifact is a private Linux development preview. See
[the corrected record](production-release.md). There is no operator waiver.
The owner canceled the soak. The archive packager now uses a reproducible
timestamp, modes and ordering and verifies commit-specific qualification logs.

On the Meshify SSD under `build/pilsner/evidence/`:

- `host-153-integrated.log`: formatting, locked build, six isolated journeys,
  strict Clippy for CLI, daemon, Hub, Hub connector and providers. Earlier
  concurrent launches timed out. Sequential retries retained the deadlines.
- `rust-153-focused.log`: CLI, providers, daemon and connector suites passed.
  `host-153-claude.log`: Codex and explicit Claude metadata fixtures passed.
- `hub-attachments-153-postgres.log`: all 33 PostgreSQL cases and teardown
  passed. The Hub now has both session MCP and attachment routes. The connector
  can stage attachments privately on Unix; no live Slack or Discord evidence.
- `identity-keycloak-saml-153-03.log`: OIDC and SAML through a disposable
  Keycloak 26.4.7 realm and Chromium. Unlinked identities and replay rejected.
  `audit-hold-153-regression.log`: 33 cases. `audit-hold-console-153-02.log`:
  scoped audit holds, overlapping ranges, paging and 390px layout.
- `app-153-drafts-unit.log`: 74 draft and tab tests, two browser WebSocket
  tests and the app type check passed. See [browser evidence](evidence/browser-rust-20261226.md).

## Historical release evidence (2026-12-25; superseded by the audit above)

Commit `1123c97e` records the protocol, configuration, CLI flag, keyboard, state, Hub trigger, and upstream-scope evidence updates. The production packager now validates structured qualification records instead of treating any filename as a pass. A locked Linux release candidate was rebuilt at `/srv/meshify/.meshify-work/build/pilsner/release/pilsner-linux-x86_64-0.1.0-1123c97e.tar.gz`; it remains intentionally non-publishable while parity, native-platform, external identity-provider, commercial/Stripe, and 24-hour stability evidence are open. See `docs/release-readiness.md`.


The locked Rust workspace verification passed through the SSD-only
`scripts/meshify-run finaltest` launcher. Cargo used
`/srv/meshify/.meshify-work/build/pilsner/cargo/home` and target
`/srv/meshify/.meshify-work/build/pilsner/cargo/finaltest`; no boot-volume
cache or temporary path was used. All workspace unit, integration, policy,
provider, relay, Hub, migration, storage, workspace and doc-test suites
completed with zero failures. The run used the current `main` commit
`52e3aad4`.

The browser attention lifecycle regression from CI run `51693812973` is fixed.
Terminal `finished` and `error` attention now reconcile through the committed
timeline directory update instead of forcing a second durable upsert; only
process-local permission attention uses the forced path. The automatic
attention contract passes through restart and legacy/modern routing, with
`pilsner-daemon` 121/121 tests, formatting and strict daemon Clippy passing.

CI run `51697263980` passed the corrected commit `299a04e7` across route,
core, browser, Community, managed-host and the final result gate. The refreshed
Linux package is
`/srv/meshify/.meshify-work/build/pilsner/release/pilsner-linux-x86_64-0.1.0-299a04e7.tar.gz`
with SHA-256
`ce64fbd6c48d2cd581bf74c4304b969a45dfaa08565031736726a807a62ca8b9`.
The matching 7,101-file Community export is at
`/srv/meshify/.meshify-work/build/pilsner/release/community-299a04e7`.

Provider and storage-model parity evidence then promoted 22 additional rows
from deterministic fixture coverage. The ledger now reports 908 verified,
665 inventoried and 96 excluded surfaces. Evidence is retained in
`docs/evidence/provider-surfaces-20261225.md` and
`docs/evidence/storage-model-surfaces-20261225.md`.

## Current release evidence (2026-12-24)

The independent Community export from `6dd9b3ddd06010b355a0712b5375effed95b381e`
passed its guarded offline qualification. It contains 7,100 exact source
checksums, 32 Cargo manifests, 28 npm manifests and no private or Enterprise
paths. The complete exported Rust suite and all 142 offline Community journeys
passed. Export: `/srv/meshify/.meshify-work/build/pilsner/release/community-152-6dd9b3dd`.
Evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/community-export-152-20261224.json`.

The full Chromium browser suite was also started against the Rust daemon with
Playwright Chromium installed under the SSD-backed build volume. The run now
reaches real UI assertions; it exposed two open client qualification gaps: the
mock-provider archive fixture does not render its expected assistant response,
and the archive-tab reconciliation path retains an archived tab even though the
daemon sends the expected `agent_update` removal frame. These browser rows remain
open and no additional UI parity is claimed from the partial run.

The isolated service qualification pass completed on the SSD-backed Docker
engine at commit `f0f8bc3a6dec0c1bb526d9eb1f8bb427fd9ddd21`. Hub PostgreSQL
passed 31 scenarios; Enterprise management passed its full locked suite plus
both 1,000-machine fleet tests; managed-host passed six policy/automation
tests; the issuer passed both signing/capacity tests; and billing passed the
lost-reply fulfillment test with issuer redelivery. Raw logs and exit markers
are under `/srv/meshify/.meshify-work/build/pilsner/evidence/`, with the
structured record at
`/srv/meshify/.meshify-work/build/pilsner/evidence/hub-enterprise-commercial-20261224.json`.
This is isolated qualification evidence. External customer Hub deployment,
identity-provider, Stripe live-mode and native-platform qualification remain
release gates. The requested 24-hour soak was not restarted.

The independent Community export from the fixed source revision
`1762b5645fbed1322121976d580f8b65439d6cce` passed its guarded offline check.
The export contains 7,099 exact source checksums, 32 Cargo manifests, 28 npm
manifests and no private or Enterprise paths. `cargo metadata` found 29
independent workspace packages, the complete exported Rust test suite passed,
and all 142 offline Community journeys passed. The export is stored at
`/srv/meshify/.meshify-work/build/pilsner/release/community-151-1762b564`.
Evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/community-export-151-20261224.json`.

The parity ledger now records 884 verified, 687 inventoried, 2 implemented
and 96 excluded surfaces. Twenty-one rows were closed or explicitly excluded
from existing storage, daemon, host-link, relay, Hub reply, configuration/
journey evidence and the empty upstream speech shell; the release parity
gate remains open for the remaining inventoried surfaces.

Nineteen bundled provider, usage-source and tunnel rows were promoted from
implemented to verified after focused Rust suites and six CLI journeys passed.
The durable proof is `docs/evidence/bundled-providers-20261224.md`.

The implemented CLI and flag rows were then promoted after the independent
Community export rebuilt the Rust workspace and passed all 142 offline
journeys. The durable proof is `docs/evidence/cli-parity-20261224.md`.

Seven Rust-backed SDK journeys also passed against the current client package;
configuration, providers, projects, agents, paired hosts, terminals and tool
policy are recorded in `docs/evidence/sdk-surfaces-20261224.md`.

Four Chromium smoke fixtures then promoted the two UI and three browser rows
covering session import, project settings, permission/question controls and
GitHub project onboarding. Evidence is in
`docs/evidence/ui-web-surfaces-20261224.md`. The remaining implemented rows
are the two workspace setup observation/blocked contracts; the Electron
desktop host smoke itself now passes under Xvfb, with evidence in
`docs/evidence/desktop-surfaces-20261224.md`.

The SQLite WAL high-water trim now runs on the independent checkpoint
connection instead of the single writer thread. The writer only sets pressure
and queues a maintenance wake, so a reader snapshot cannot hold the writer
queue during `wal_checkpoint(TRUNCATE)`. The storage checkpoint tests, all 121
daemon library tests and strict Clippy for both crates passed; the 24-hour stability gate
remains intentionally unrun after this change.

The fixed Linux release package was rebuilt from `c2631a0d`, passed CLI help
and isolated daemon start/status/stop, and is archived at
`/srv/meshify/.meshify-work/build/pilsner/release/pilsner-linux-x86_64-0.1.0-c2631a0d.tar.gz`.
Evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/production-artifacts-20261224-c2631a0d.json`.

On 2026-12-24, Community export 147 passed from the clean `4e212c9b`
tree: 7,099 source checksums with zero mismatches, 32 Cargo manifests, 28
npm manifests, the complete exported Rust test suite, and all 142 offline
Community journeys. The export contains no private Git history or Enterprise
source and is stored at
`/srv/meshify/.meshify-work/build/pilsner/release/community-147-4e212c9b`.

The repository-scoped Pilsner GitHub App `pilsner-ai-internal-development`
successfully pushed the release evidence commits through `6a020843` to
`Pilsner-AI/Pilsner-Private`. Remote HEAD verification passed; no GitHub CLI
login or personal token was used.

Commit `a32ab814` adds direct evidence for seven configuration capabilities
(idle runtimes, provider configuration, listen addresses, settings writes,
schema, config location and password authentication). The parity ledger now
reports 643 verified, 727 inventoried, 204 implemented and 95 excluded rows.

Commit `726e1f2d` adds direct evidence for 13 CLI aggregator surfaces. The
parity ledger now reports 656 verified, 714 inventoried, 204 implemented and
95 excluded rows; release parity remains open for the remaining inventoried
surfaces.

Commit `5516bfc8` adds direct evidence for five wire surfaces and two state
surfaces. The parity ledger now reports 663 verified, 707 inventoried, 204
implemented and 95 excluded rows.

The locked Rust workspace Clippy gate also passed with
`cargo clippy --locked --workspace --all-targets -- -D warnings` under the
SSD-only Meshify launcher. Evidence is recorded at
`/srv/meshify/.meshify-work/build/pilsner/evidence/clippy-workspace-20261224.json`.

The locked workspace test rerun on commit `2df5526f` also passed under the
SSD-only launcher, including unit, integration and doc-test suites. Evidence:
`/srv/meshify/.meshify-work/build/pilsner/evidence/workspace-test-20261224.json`.

The full container package qualification passed on commit `55622488`: Helm
validation, Community Hub/host/relay images, Enterprise management and managed
host images, non-root UID checks, health endpoints and required executables all
passed. Evidence:
`/srv/meshify/.meshify-work/build/pilsner/evidence/package-build-20261224-success.json`.

A candidate manifest now records the Linux package hash, Community export,
deployed Worker version and the remaining release gates. It is intentionally
marked non-publishable until parity, native-platform, stability, live
integration and commercial qualification are complete:
`/srv/meshify/.meshify-work/build/pilsner/release/pilsner-0.1.0-candidate-manifest.json`.

Unit 140 adds provider-native MCP server configuration to agent creation and restart. The daemon validates bounded stdio/http/sse definitions, stores them in a provider-bound private table, excludes them from directory projections, and forwards them to Codex `thread/start` config and ACP `session/new`/resume requests. Schema migration 29, daemon/provider tests and strict Clippy passed. Direct daemon validation tests now cover accepted local HTTP/stdio entries and rejection of remote plain HTTP and malformed names. Backup/restart storage coverage now verifies private MCP configuration survives restore and remains absent from public projections. Creation-policy regression coverage now confirms explicit null MCP settings remain absent and do not reserve resources.

The independent Community export at d935fab1 passed from a clean allowlisted tree: 7,097 exact source checksums, 29 independent manifests, the complete exported Rust test suite, and 142 offline journeys. It includes terminal replay, timeline notifications, Hub execution MCP, relay, provider, MCP, recovery and backup journeys.

The independent Community export at `a466846b` passed after the schema-fixture
and dependency updates: 7,098 exact source checksums, 29 independent
manifests, the full exported Rust workspace test suite, and all 142 offline
Community journeys. The export is stored at
`/srv/meshify/.meshify-work/build/pilsner/release/community-145-a466846b`.

Terminal replay unit 142 now serializes bounded scrollback without synthetic padding, preserves hard breaks, soft-wrap seams, styles, wide cells, cursor state and input modes, and keeps old padded worker responses compatible in the bridge. The Rust terminal and bridge suites pass (14 terminal unit tests, 4 drain tests, 1 scripts test, 3 graphical bridge tests), the CLI builds, and `terminal_reflow_journey.py` passes a real detached PTY reconnect with live output. The pinned xterm comparator now passes Paseo 0.20.1 and 0.21.3 after correcting the row wrap boundary and comparator live-frame setup.

Development snapshot: 2026-12-21 UTC. The repository is a working development
build. Do not describe it as release-qualified. See backlog.md for remaining gates.

On 2026-12-23, the independent Community export at
`/srv/meshify/.meshify-work/build/pilsner/release/community-146-5d481238`
passed from the clean `5d481238` tree: 7,098 source entries verified with
zero checksum mismatches, 32 Cargo manifests, 28 npm manifests, the complete
exported Rust test suite, and 142 offline Community journeys. The export
contains no private Git history or Enterprise source. A release-profile CLI
was also built at
`/srv/meshify/.meshify-work/build/pilsner/cargo/prod-release/release/pilsner`.

The release-profile 24-hour stability qualification started on 2026-12-23
with 20 mixed workers, two planned restarts, nine-second resource samples,
checkpoint diagnostics and a fresh SSD output at
`/srv/meshify/.meshify-work/build/pilsner/benchmarks/host-24h-5d481238.jsonl`.
That attempt stopped at 5,517 seconds with `outcome: fail`: all 20 workers
hit turn timeouts while the writer queue reached roughly 29 seconds, and the
shutdown integrity checks exceeded their budget. The failure coincided with a
foreground workspace compilation, so it is retained as a failed contention
attempt and is not release evidence. A clean rehearsal and a new long run are
required; no pass is claimed until the harness records `complete` with
`outcome: pass`.

The clean replacement rehearsal for release revision `45103492` passed for
180 active seconds with 20 mixed workers, two restarts, 3,780 turns, 40
restart replays, exact provider ledgers and zero worker failures. Its evidence
is `/srv/meshify/.meshify-work/build/pilsner/benchmarks/host-rehearsal-45103492.jsonl`.
The replacement 24-hour qualification ran as the SSD-backed user unit
`pilsner-soak-r5.service`, with all temporary homes under
`/srv/meshify/.meshify-work/build/pilsner/benchmarks/tmp-soak-r5`. It stopped
at 9,238 seconds with integrity `ok` and 190,690 confirmed turns, but 14
worker timeouts followed a writer-queue spike up to 13.9 seconds. The soak is
stopped per operator direction; no stability pass is claimed.

The release-profile terminal benchmark passed on the short SSD temp root. Raw
WebSocket input measured 0.378 ms p50 and 0.576 ms p95 with 20 concurrent
streams. Chromium 155 at 1440x900 measured 9.4 ms p50 and 15.8 ms p95 input
round-trip, with 26.6 ms p50 and 33.4 ms p95 DOM delivery under the same
load; all 20 synthetic agent streams delivered their complete output. Full
results are in
`/srv/meshify/.meshify-work/build/pilsner/evidence/terminal-browser-5d481238.log`.

The daemon now serializes first-use terminal-worker discovery per host. This
prevents concurrent list/script/terminal requests from racing on the private
worker registration while leaving steady-state terminal operations concurrent.
Formatting and the full daemon library suite passed for this revision:
121 tests, zero failures.

The app now carries a small local Lucide context compatibility layer because
Lucide React Native 1.50.0 does not export the historical `context` subpath.
The app typecheck no longer reports that missing module; it remains blocked by
the pre-existing `LayoutValue` React Native style typing family and a few
third-party prop-version mismatches.

The excluded Enterprise, billing and issuer workspaces passed their locked SSD
test runs on 2026-12-23. Enterprise library, draft, fleet, SSO, SIEM and
qualification tests passed with only the two explicit fleet-scale opt-ins
ignored. Billing contact, payment, receipt and reconciliation tests passed;
the outbox test requiring an issuer executable remains intentionally ignored.
Issuer signing and offline-capacity tests passed. Evidence:
strict Clippy also passed for all three workspaces. Evidence:
`/srv/meshify/.meshify-work/build/pilsner/evidence/enterprise-commercial-tests-20261223.log`.

The complete web application export also passed after the Lucide compatibility
change. Client, protocol, relay, highlight, audio and plugin dependency builds
passed, and Expo emitted 26 web bundles and 45 assets from 6,326 modules.
Evidence:
`/srv/meshify/.meshify-work/build/pilsner/evidence/app-web-build-20261223.log`.

The subsequent browser qualification found and fixed a second web-only startup
failure. `SheetHostScope` had imported `BottomSheetModalInternalProvider` from
the public `@gorhom/bottom-sheet` root even though that package does not export
the provider. The scope now imports Gorhom's compiled context module, preserving
the same context instance used by `useBottomSheetModalInternal`. The rebuilt
web export passed the Chromium terminal benchmark with zero and 20 concurrent
streams; all terminal echoes and synthetic provider output matched. Under 20
streams, p95 input round-trip was 15.8 ms and p95 DOM delivery was 32.5 ms.
Evidence:
`/srv/meshify/.meshify-work/build/pilsner/evidence/terminal-browser-current3.json`.
The benchmark now uses the stable `welcome-direct-connection` test id rather
than a localized label.

The 30-pair Linux startup comparison also passed for the release-profile CLI
against both pinned Paseo hosts. Pilsner's fresh-start median was 127.8 ms
(p95 1.13 s) with 30,290 KiB median RSS, and warm-start median was 13.2 ms
(p95 28.5 ms). Paseo 0.20.1 and 0.21.3 remained in the multi-second startup
and hundreds-of-megabytes RSS range. Raw evidence is
`/srv/meshify/.meshify-work/build/pilsner/evidence/host-startup-941aeb56.json`.

On 2026-12-23, commit `b0bdd543` patched the open JavaScript dependency
findings in the workspace and frozen Paseo fixtures. The resolved graph uses
`es-toolkit` 1.53.1, `jsdom` 28.0.0, `@types/jsdom` 30.0.0 and `parse5` 8.1.1.
Six DOM-heavy suites passed 25 tests, `npm ls` exited cleanly, both fixture
installs resolved parse5 8.1.1, and the two frozen Paseo CLIs printed help.
The app typecheck remains blocked by pre-existing React Native layout errors
unrelated to these packages. GitHub's Dependabot scan has not yet refreshed
the two fixture alerts.
Commit `34be01b1` then moved Axios to 1.21.0 in the workspace and desktop
package. The dependency tree is clean and the same six DOM-heavy suites pass
25 tests. Domutils remediation is intentionally pending: forcing 4.1.0 into
css-select 5/React Native SVG causes `adapter.isTag` failures, while css-select
7 is outside the current native dependency range. GitHub alerts 389-400 are
dismissed as tolerable risk with that compatibility limitation recorded.

The guarded terminal reflow capture for the fixed replay passes on the Meshify
SSD. Both pinned implementations retain hard breaks, scrollback, live output
and cursor state through the 32-column resize and return to the original
width. The Rust and detached PTY replay checks remain passing.

On 2026-12-23, the guarded production site export passed the Chromium preview
matrix on five viewport widths (55 public pages), GA4/CSP/privacy validation
on 56 pages, and all nine Cloudflare contact-worker tests. The private Rust
workspace then passed `cargo test --locked --workspace` with 991 tests across
179 suites, zero failures and 34 intentional ignores. CI run `51388098884`
passed all ten jobs for commit `e734351a`.

The WAL checkpoint worker now yields for 25 ms while the writer owns a
high-pressure trim, avoiding a CPU busy-loop during long or failed trim
attempts. The focused checkpoint test and strict daemon Clippy pass; this is
an operational improvement and does not by itself qualify the open 24-hour
stability gate.

The updated release binary passed a fresh 180-active-second mixed soak with
20 workers and two planned restarts: 3,763 confirmed turns, 933 same-epoch
replays, 40 restart replays, zero worker errors, exact provider ledgers,
checkpoint diagnostics and SQLite integrity. This is a passing rehearsal;
the 24-hour stability qualification remains open.

The public site now includes dedicated Security, Integrations and Changelog
pages. The guarded Rust exporter emitted 58 public pages and a 58-URL sitemap;
production analytics validation passed, and Chromium checked every page at
1440, 1024, 768, 390 and 320 pixels with local assets, links, section anchors
and the interactive demo. The contact form, mail privacy checks and worker
tests remain green. The production Wrangler dry run read 80 assets and all
Cloudflare bindings successfully. On 2026-12-23 the Worker deployed as version
`f4ce51b2-7bc2-4490-9d25-0c92d2c6463b` to both custom domains. The first HTTPS
verification returned 200 for all three new pages, with one GA container and
no plaintext `@pilsner.app` address; repeated edge probes were stopped after
Cloudflare began rate limiting the checker. Raw deployment evidence is in
`/srv/meshify/.meshify-work/build/pilsner/evidence/site-live-deploy-20261223.json`.

The latest self-hosted package run still stopped at Debian image bootstrap
because Docker Desktop received invalid `InRelease` signatures from the Debian
mirrors. Apt verification remains enabled; package qualification is waiting on
the runner's Docker image or network cache repair.

The `browser_host` parity row (`CAP-6CD64A953CD7`) is now verified from the
client handshake tests and 68 browser-automation protocol/schema tests. This
covers old/new registration compatibility; a real Rust browser automation
broker is still an implementation gap.

GitHub Actions run `51431381652` passed the corrected self-hosted core job and
CI result after the runner filesystem isolation fixes. This verifies the
private runtime directory, guarded Rust tempfiles and `umask 077` changes on
the designated runner; the earlier 51391723293 failure remains historical.

On 2026-12-24 the locked release CLI and terminal worker were rebuilt under
the guarded SSD target. CLI help and an isolated daemon start/status/stop smoke
passed. Artifact hashes and paths are recorded in
`/srv/meshify/.meshify-work/build/pilsner/evidence/production-artifacts-20261224.json`.

The same binaries are packaged as the reproducible Linux x86_64 candidate
`/srv/meshify/.meshify-work/build/pilsner/release/pilsner-linux-x86_64-0.1.0.tar.gz`.
The archive contains the CLI, terminal worker, README, Apache and FSL licenses,
and NOTICE; its SHA-256 is
`fc37e7de6a14e2c82c9dda73853783776ab6bc3b22ffae4938f9b647b36a577f`.

Four protocol binary-frame suites then passed 33 tests for diff encoding,
demultiplexing, terminal frames and file-transfer frames. The three matching
parity rows are now verified; the ledger has 734 inventoried and 636 verified
items.

## What has run

All ten integration jobs for b7af5396 and its dependency submission passed
on the self-hosted runner (50839591127 and 50839591467).

The four isolated checkpoint comparisons on 17632821 missed the turn
deadline. All 2,727 confirmed turns reconciled to the provider ledgers
and durable completions. Both stopped-state integrity checks passed in
each run. See performance.md for unconfirmed outcomes, one failed shutdown
and the decision to retain the existing scheduler. No 24-hour pass yet.

Custom mode icons passed the two pinned downgrade functions for normal
lists, catalog encodings, cache hits and live reload. Four sockets shared
one client ID and retained distinct projections without modifying cached
mode data. The mode CLI, catalog edit race, provider visibility, 41 Rust
tests, strict Clippy and formatting passed (icons-137-integrated-01.log).

Provider visibility matched both frozen implementations for six client
profiles with raw and compact catalogs, cross-view reuse attempts and
same-client socket updates. Eighteen Rust tests, the public provider SDK,
agent listing, background and event journeys, the two bundled ACP fixtures,
strict Clippy and formatting passed. See provider-136-integrated-01.log
and provider-136-catalog-01.log.

At 8c5cc698 the independent Community export passed 971 Rust cases
(34 ignored), 137 offline journeys, 29 internal manifests and both exact
7,086-file checksum checks. See community-132-8c5cc698.log.

The prior host sent the reasoning merge tag even to legacy connections.
Both frozen projection implementations now agree with the wire fixture
for canonical rows, merged pages, boundaries, source ranges and final
timestamps. Direct and paired socket views passed along with 16 engine
tests, the paired authorization fixture, 768 ordered deltas and rewind
recovery. See reasoning-135-integrated-01.log. No real providers ran.

At the paid-through instant, reset enrollment, revoke approvals and audit
settings updates now return 422 and preserve stored state. History retains
the newest 100 revisions per machine. Preview and exact replay did not
change history or the audit sequence. The first integration returned 409
for an expired proposed lease; it now returns 422 while revision conflicts
remain 409. CLI, HTTP, Chromium (synthetic and live loopback), 47 Enterprise
tests, formatting and strict Clippy passed. Two opt-in tests were ignored.
See policy-history-133-integrated-02.log and [fleet operations](fleet.md).

Machine groups passed the CLI, HTTP, and both Chromium fixtures. In the
real service exercise a group changed between preview and publish. The
old batch was refused without installing policy; reload, review and a new
publication delivered revision 3. Resetting the enrollment under the same
machine ID invalidated its group membership. The managed-hooks suite ran
43 cases with two ignored; strict Clippy and formatting passed. See
machine-groups-132-integrated-01.log. All licenses and enrollment data
were synthetic and the service was isolated on loopback.

The independent Community export of f6834de7 passed 967 Rust cases
(34 ignored), 135 offline journeys and 29 independent manifests. Both
checks covered exactly 7,082 source files (community-129-f6834de7.log).
GitHub's browser job in 50832785915 assumed a background agent would
appear on a socket missing the capability. The same pinned daemon passed
the corrected browser contract at 5702f6ef with one opt-in and one legacy
socket (directory-129-runner-fix-01.log). The dependency graph passed in
50832785991. The superseded workflow was cancelled.

Both staged upstream daemons accepted arrays containing unknown variants
but rejected missing arrays, non-arrays and malformed notification flags
with unknown_schema. Both acknowledged an event ID even on legacy sockets.
The Rust daemon now matches their normalization and projects live IDs only
for owned subscriptions. Both pinned comparators passed for session events
and six project views; 24 Rust tests, six adjacent journeys, the browser
contract, formatting and strict Clippy passed. The revocation test uses
an already-visible project for removal: a never-visible project need not
create a tombstone. See event-frozen-130-shapes-01.log, event-130-integrated-01.log,
event-130-existing-01.log and project-131-integrated-02.log.

The baseline replaced legacy history without rotating its visible epoch.
After fixing history and subscriptions the expanded test exposed a second
problem: search found the retained prompt but returned the raw epoch.
Both views now pass the real daemon journey, the two pinned epoch helpers
and message schemas through search, prompt listing, fork boundaries,
freshness, restart and replay. The companion interruption, recovery and
paired-read cases passed, as did six focused storage cases and the
768-delta burst with 45 and 43 writer jobs. See rewind-128-integrated-01.log
and rewind-129-integrated-01.log. Tests used synthetic Codex sessions.

GitHub run 50825149908 passed all ten jobs at 8b5e9140; the resolved
dependency graph also passed in 50825150018. The independent Community
export at f2823b0d timed out during SSH schedule creation. A single run
then timed out on pause. The diagnostics fixture and a full unchanged
repeat passed without increasing the 20-second operation limit. The latter
ran 958 Rust tests (34 ignored) and 132 offline journeys with 28 internal
manifests and 7,069 unchanged source checksums. See community-120-f2823b0d.log,
community-ssh-120-reproduce-01.log and community-120-f2823b0d-retry-01.log.

Workspace waiting state previously failed a legacy exact-read assertion.
Both direct sockets now preserve the same canonical directory revisions
through a rename and transition to done, with different waiting labels.
The two pinned validators agreed. The paired fixture now creates a real
agent through the API before seeding its stopped-state status, replacing
an invalid partial SQL row. Both routed views passed. See
workspace-127-integrated-01.log and workspace-127-paired-02.log.

The old daemon exposed individually backgrounded agents in a legacy
inclusive view. Two sockets sharing a client ID now see the correct
pages, sync generations and live updates independently, including after
an attempt to release the other socket's subscription. Four storage
tests, the two-socket fixture, SDK, CLI listing and deletion, SSH, strict
Clippy and formatting passed. See visibility-integrated-125-01.log.

Direct WebSocket framing passed 184 Rust tests, strict workspace Clippy,
formatting and six journeys (files, restart, shutdown, SSH, host and
paired MCP send). Both frozen client codecs sent and received multipart
raw and compressed responses over real WebSockets. A bad header closed
only its own socket. Conversely, the Rust SDK inspected both staged
Paseo daemons and exchanged a compressible 4,500-byte correlation ID.
See frame-integrated-124-01.log and frame-frozen-124-01.log.

Stability attempt 101 failed before its first restart after 146,181
confirmed turns. See performance.md for admission and checkpoint timings,
the complete ledger scan and the unavailable stopped-state integrity checks.

The 1,000-machine release qualification passed after canary and paginated
inventory checks were added. The smaller case passed too. See
fleet-canary-123-release-01.log and fleet-qualification.md. The management
suite passed 39 cases (two opt-in workloads skipped), formatting, strict
Clippy and two Chromium journeys. The real service saw a CLI preview, a
browser preview and publication, a CLI no-op retry and a second machine
reconciliation. Rejected and audit-capacity failures left no partial batch.
See fleet-publish-122-integrated-01.log. These are local synthetic grants.

GitHub run 50818396089 passed all ten jobs at 5704b522. The independent
f68383ee Community build first timed out awaiting a fresh endpoint during
the second crash scenario. Two isolated repeats and a full unchanged run
passed with the original timeout. All 7,065 checksums matched before and
after 950 Rust passes (33 ignored) and 131 journeys; 28 manifests resolved
inside the export (community-117-f68383ee-retry-01.log). The revised
diagnostics distinguish process exit, endpoint state and status failures
without copying the daemon log. Both crash journeys passed again.

Fleet inventory passed 35 Enterprise tests (two opt-in workloads ignored),
formatting, strict Clippy and two Chromium fixtures. The live local service
checked activation, enrollment, serving a policy, renewal and scope denial.
The earlier build did not refresh inventory after installation; the rebuilt
console does. The simulated API covers late responses, keyboard navigation
and 390px layout. See fleet-inventory-121-integrated-01.log. Ten CI routing
tests, ShellCheck and Bash syntax checks passed for the browser job.

The release-profile fleet fixture passed in 160.01 seconds with 1,000
logical identities, replacement, policy redistribution and three delayed
reconnections. See fleet-qualification.md and fleet-redistribution-120-01.log.
The managed-hooks suite passed 31 cases (two opt-in workloads skipped),
a separate supervised CLI run, formatting and strict Clippy. The CLI test
covers immediate fetch, 0/default/50% offsets, HTTP 503 backoff, SIGTERM
while asleep or fetching, lock release and redaction. See
enterprise-integrated-120-01.log. The scheduler distribution test uses
synthetic IDs; it does not measure a live deployment.

Local step schema references passed 121 Hub tests and a repeated contract
case, 31 isolated PostgreSQL cases, direct and MCP connector journeys,
project installation, execution MCP, Chromium, formatting and strict Clippy.
The same vectors passed the pinned Hub validator with Ajv 8.20.0. The
initial HTTP fixture conflated validation and installation error codes;
it now asserts each code separately and checks the precise step output path.
See hub-refs-{integrated-119-02,postgres-119-01,pinned-119-01}.log.

Paired MCP queue admission passed 19 Rust tests, four journeys and the
separate lost-acknowledgement policy case. The manager withheld the reply
after destination admission; after reauthorization the exact retry returned
one message ID with no duplicate user message. Replacing the registration
refused the old key. See paired-send-integrated-118-01.log and
paired-send-policy-118-02.log.

The paired MCP read path passed 144 storage and 38 MCP/host-link tests,
plus a two-daemon policy fixture. A workspace denial and manager policy
revocation during destination lookup both suppressed delivery. The first
integrated journey failed to list workspaces after a grant replacement.
Four unchanged repeats passed; no root cause is established. See
paired-mcp-{integrated-116-01,observe-116-02,local-116-03,repeat-116-04}.log.
The combined build with paired activity passed 42 Rust tests (one child
helper ignored), all three MCP journeys, strict Clippy and formatting
(paired-activity-integrated-117-01.log). Tests used synthetic providers.

The 0496c769 independent Community export passed both Hub completion
modes and the separate HTTP worker journey. All 28 workspace manifests
resolved within the tree. Before and after 938 Rust tests (33 ignored)
and 130 offline journeys, 7,062 source checksums and the file inventory
matched (community-113-0496c769.log).

Paired history and directory checks passed with an isolated relay and two
Rust daemons. The one-event SDK walk matched exclusive pages in both
directions through filtered rows. The first browser fixture assumed two
pages; 15 turns span more than that, so it now follows the returned bounds.
See paired-pages-rust-114-01.log (26 passed, one ignored),
paired-pages-sdk-114-01.log and paired-pages-browser-114-02.log.

The first directory fixture exposed the legacy workspace fallback on a
routed child. Advertising workspaceMultiplicity restored real workspace
requests and removed duplicate pages. The 35-agent browser case caught
a moved selection after a queued message; Refresh now rechecks the front
page once. Chromium, 62 focused reader and locale tests, app type checking,
the file size gate, Rust Clippy and both wire and SDK tests passed. See
paired-directory-{rust,sdk}-115-01.log and paired-directory-{web,units}-115-02.log.

Hub execution MCP passed 140 Hub and connector Rust cases, all 30 isolated
PostgreSQL cases, four CLI invocations, strict Clippy, formatting and the
Chromium activity and calendar journeys. A simulated lost reply repeated
the exact tool request without creating another agent. A validation failure
reported no reusable session. A replacement lease or ordinary completion
invalidated the old capability. See hub-execution-integrated-113-01.log,
hub-execution-postgres-113-01.log and hub-execution-contract-113-02.log.
These are synthetic workers; the provider itself did not invoke the tool.

At 3d8b2fc6 the independent Community tree built and passed 929 Rust
tests (32 ignored) and 128 offline journeys. All 28 manifests resolved
locally. The same 7,056 source files matched before and after the checks
(community-111-3d8b2fc6.log). GitHub workflows 50805413663 and
50805413713 passed at ed81af4f.

The integrated paired queue passed 26 Rust cases (one child-process
helper ignored), three SDK and raw wire journeys and strict Clippy.
The first pass caught formatting in the optimized grant lookup. After
formatting, the full pass succeeded. An Interact pairing admitted one
prompt behind an active synthetic turn. Restarting both daemons and
replaying it left the provider journal unchanged. Observe, unsupported
controls, retired grants and changed bodies were refused. The CLI and
SDK confirmed that device IDs are absent from published queue and history
data. Chromium checked one exact mobile send, the reply after refresh,
no Observe composer, and no draft resubmission on desktop reopen.
See paired-queue-110-02.log, paired-queue-cli-111-01.log and
paired-browser-111-01.log.

The Devices reader passed real Chromium at desktop and 390 px widths.
It contacted the peer only on demand, displayed plain text, cleared on
disable or remote revocation and kept history out of browser storage.
The destination policy test covers all five read contracts and denial
at the second authorization check. Agent detail and timeline now also
reject an archived parent workspace. See paired-browser-109-01.log and
paired-destination-109-01.log. No physical phone was used.

All ten jobs at ded113f1 passed in GitHub run 50799773696.

At ded113f1 an independent Community tree passed 914 Rust tests (32
ignored), 127 offline journeys, 28 independent manifests and the exact
set of 7,040 checksums before and after the build. See
community-104-ded113f1.log. This snapshot predates the paired read channel.

Paired read channels passed a two-daemon SDK exercise over the loopback
relay. Live reads showed only the destination's fixture agent and history.
An archive request and a nested route were refused. Independent disposal,
disable, re-pairing and remote revocation were checked, including old-client
read refusal after closure. The protocol and client suites passed 1,211 and
486 tests. See paired-integrated-108-01.log, paired-daemon-108-02.log,
paired-sdk-{client,protocol}-108-01.log and paired-sdk-release-108-01.log.
Both pinned host-route codecs matched byte for byte including invalid UTF-8,
leading BOMs, nonzero offsets, opaque nested frames and upper bounds
(hub-and-frames-107-01.log). Routed binary operations remain unsupported.

Inline Hub expressions passed 113 local Hub tests, the two connector
journeys, Chromium, strict Clippy and 29 isolated PostgreSQL cases.
The extra one-step fixture passed on both databases without named
expressions, including inert template text after reopening the store.
The same integration run exercised Muse's private tool IDs, settled
foreground calls and stable timeline after restart with a synthetic peer.
See hub-inline-106-01.log, hub-and-frames-107-01.log and
hub-inline-postgres-106-01.log.

Hub computed routing passed 112 local tests, both connector journeys,
Chromium at two widths and strict Clippy. The extended HTTP test passed
SQLite and all 29 isolated PostgreSQL cases passed. Both direct and
aliased nested selectors kept the worker and provider paired across
restart, refusal of a changed report and withdrawal of a candidate grant.
Input-only selection needed only the chosen worker online. See
hub-computed-105-{01,02}.log and hub-computed-postgres-105-01.log.

Hub schema 18 passed 106 local Hub tests, both connector journeys,
Chromium, strict Clippy and all 29 isolated PostgreSQL cases. The database
fixtures checked typed final values directly, including a first-step value
and no partial result on failure. Two restarts did not re-dispatch jobs
or expand template-like inserted text. See hub-values-104-02.log and
hub-values-postgres-104-01.log.

Claude's interactive stream passed synthetic initialization, allow, deny,
question, withdrawal, timeout, cancellation and restart cases. The initial
one-shot process test exposed a retained stdin handle. Closing it restored
EOF while preserving native result delivery. The mixed-message fixture
retained the active session's pre-question explanation exactly once and
omitted private tool echoes. All 82 provider tests, strict Clippy, six
CLI journeys and two Chromium checks passed in claude-integrated-103-03.log.
An installed Claude version and authenticated account remain unqualified.

The desktop owner and password WebSocket fixtures checked the new public
question lookup, stale and wrong-agent IDs, and refusal after restart.
Chromium inspected Codex questions explicitly and returned exactly one
native answer at each of 1380 and 390 px. The first test used the same
prefix for the saved session and private callback IDs. Separating those
fixture IDs left the original privacy assertions intact. The app type and
size checks, 1,211 protocol tests, 483 SDK tests, 56 focused UI and locale
tests, CLI permission journeys and strict daemon Clippy passed. See
questions-rust-102-01.log, questions-web-102-02.log and
question-app-browser-102-03.log. Physical device coverage is still open.

At 235cdf7f GitHub run 50785443692 passed all ten jobs. The resolved
dependency graph submission also succeeded in 50785443641.

Community export 78b59362 passed 885 Rust tests (29 ignored), 126
offline journeys, 28 independent manifests and the exact set of 7,028
checksums on unchanged retry (community-99-78b59362-retry-01.log).
The initial run missed an HTTP reply after a service relisten. A separate
reproduction verified the reply but timed out during cleanup. Keep both
observations open as intermittent (service-export-99-repro-01.log).

Hub schema 17 passed 102 local Hub tests, 28 isolated PostgreSQL cases,
strict Clippy, Chromium and both CLI/connector journeys. A nested enum
selected an exact worker and provider; removing a waiting candidate
retired the lease. Both model choices and two skipped-producer paths
replayed without new calls. See hub-routes-101-02.log and
hub-routes-postgres-101-01.log.

Muse public summary and question fixtures passed all 71 provider tests,
policy SDK checks, CLI permission and image journeys, and strict Clippy
(muse-integrated-100-01.log). The extended CLI journey in b9303a44 also
passed stdin answers, invalid retries, explicit refusal, private field
omission and restart. No authenticated provider was used.

Hub schema 16 passed 97 local Hub tests, strict Clippy and all 27
isolated PostgreSQL tests, including upgrades from version 14. Two Linux
CLI/connector journeys checked ordered delivery, conditional execution,
private result fields and exact receipt replay across restart. Chromium
checked skipped and mixed workflows, zero attempts on an all-skipped
run, and legacy single-job details. See hub-conditions-100-01.log,
hub-conditions-postgres-100-01.log and hub-conditions-browser-100-01.log.

The fifth 24-hour run failed before the first restart: 19 timeouts at
32,528 confirmed turns. The ledgers retained every confirmed turn plus
19 further dispatches. Both integrity checks passed. See performance.md
and host-97-24h-01.jsonl for the split commit timings.

Pilsner invitation QR codes from the Rust CLI and the rendered app were
decoded with ZXing. Both app widths (1380 and 390) matched the privately
copied token. Only the first redemption succeeded. All 10 invitation and
scanner tests passed with simulated camera events. Real-device qualification
remains open. See qr-web-99-01.log and qr-decode-99-02.log.

Devices and the SDK passed offline review and cancellation, confirmation
after reconnecting the peer, stale reviews and duplicate rejection, owner
policy revocation, rename, clear, disable, enable and forget. App types,
1,211 protocol tests and 481 client tests passed (paired-join-web-98-01.log,
paired-join-policy-98-02.log). Registry checks reserve space for observations
and decline known oversized additions without consuming an invitation.
See pair-registry-integrated-99-01.log.

The synthetic Codex callback suite now checks current-turn patch evidence
and excludes network and permission expansions from command preapproval.
All 67 provider tests, the daemon policy fixture, and SDK Codex and ACP
journeys passed (provider-identity-98-suite-01.log and
provider-identity-integrated-98-02.log).

Hub schema 14 queued jobs, active leases, one-step reinstall and the same
delivery receipts survived the upgrade to 15 in SQLite and PostgreSQL.
A simulated newer schema was refused. All 26 isolated PostgreSQL cases
and cleanup passed in hub-upgrade-postgres-98-01.log.

The owner's paired-host connection check passed against a loopback relay
and two local daemons. Chromium observed no automatic probe, a reachable
peer and a failed attempt after stopping it. The SDK refused stale IDs,
password access and disabled registrations; a revoked remote grant was
unreachable. All 1,211 protocol tests and 479 client tests passed, as did
app type checking and the web size check (probe-web-96-02.log). Sixteen
link tests covered changing a grant during a request and withholding the
reply; the local daemon policy and CLI journeys passed. See
link-probe-96-tests-01.log and probe-host-integrated-96-01.log.

Hub schema 15 and connector verification: 109 local Rust tests passed,
25 isolated PostgreSQL cases passed separately, and strict Clippy passed.
Synthetic Codex received the native schema and the exact schema instruction.
Only the completed producer's JSON supplied the next prompt. Invalid JSON,
missing properties and changed retries could not advance a sequence. A
one-step result stayed out of activity history and NUL and oversized
substitutions failed before dispatch in additional SQLite checks.
See hub-output-integrated-95-02.log, hub-output-suite-95-03.log,
hub-postgres-95-01.log and hub-edge-96-01.log.

The fourth stability attempt stopped after 24,140 confirmed turns and
6,027 replays. All twenty workers timed out before restart. The provider
ledger retained every confirmed turn, but stopped-state integrity was
inconclusive. See performance.md and host-92-24h-01.jsonl.

Ordered manual Hub workflows passed 85 local Hub tests, strict Clippy,
24 isolated PostgreSQL cases and two real CLI/Hub/connector journeys with
a synthetic provider. The two-step fixture observed exactly two agent IDs
and one public run across retry and daemon restart. Other checks covered
deadline equality, revoked worker and project grants, replaced job IDs,
changed terminal reports and a missing successor. Chromium showed step
progress at 1100 and 390 px without exposing prompts, lease tokens or job
IDs. See hub-integrated-94-01.log and hub-postgres-94-01.log.

The independent Community export at eea203a5 passed 865 Rust tests
(24 ignored), all 125 offline journeys, 28 independent manifests and
7,015 exact file checksums (community-92-eea203a5.log). The export
precedes the ordered Hub workflow work. GitHub run 50776815689 passed
at 1121a22c, before this export and the Expo change.

The Expo module scripts update (#72, 46d3ca9d) passed strict installation
and reinstall, matcher checks with glob 14 scoped to the updated parent,
audio type checking and 33 audio tests. Chromium, packaged Linux desktop,
profile isolation and draft recovery passed. See expo-client-integrated-91-01.log
and expo-packaged-linux-91-01.log. Native device qualification remains.

The Rust writer drains already queued adjacent text and reasoning deltas
without delaying the stream. All 768 events matched across live and stored
timelines and restart. The SDK and Chromium Markdown journeys passed,
including a narrow viewport and reload (stream-batch-integrated-92-01.log).
See performance.md for the workload and ongoing stability qualification.

The a24a943 stability attempt failed after 175,764 completed turns. Eleven
workers reported timeouts. It did not reach any planned restart or final
integrity checks. See performance.md and host-72-24h-01.jsonl.

The Rust tool-policy slice passed 208 storage, domain and provider tests,
163 daemon and runtime tests and strict Clippy. Coverage includes a schema
27 upgrade retaining the original prompt and receipt, an older upgrade from
21, child denial without inherited approvals, restart, rejected malformed
input before reservation, a password turn between owner turns, and two
mid-session authorization changes. The SDK, CLI, MCP, backup, schedule and
both pinned creation journeys passed. See policy-storage-89-02.log and
policy-integrated-89-03.log. These are local fixtures. Native approval
identification is limited to two Codex callbacks.

In Chromium, Deny originally sent an unsupported note and left the ACP
provider waiting (permission-browser-baseline-90.log). The Rust host now
explicitly declares decision-only callbacks and the app omits that note.
The peer received the expected reject-once, allow-once and cancel replies
at 1380 and 390 px (permission-browser-candidate-90-01.log). Spoofed native
and MCP display data never received automatic approval. The contract checks,
1,211 protocol tests, 478 client tests, app type checking and web export
passed (permissions-contract-90-01.log, permissions-web-90-01.log).

The independent Community export at 84251015 passed 846 Rust tests (24
ignored), all 124 offline journeys, 28 manifests and an exact set of 6,998
files. See community-86-84251015.log. Later work is outside that snapshot.

The SDK created background workspaces and standalone background helpers,
checked default and scoped observations, and replayed a combined creation
after a real daemon restart with exactly one initial reply. Provider refresh
now validates admission before acknowledging discovery. Reads and refreshes
denied by policy receive redacted, correlated errors. A gated provider still
allowed a same-socket ping. Both pinned creation clients, policy tests and
strict Clippy passed (background-refresh-integrated-87-01.log).

The current SDK and Chromium Devices used the local owner's saved pairings
without establishing a remote route. Tests covered independent observers,
CLI edits, replacing a pairing, stale registration refusal, disabling,
scope denial and revoking an active observation. Re-pair of a disabled
registration was correctly refused; the fixture now first re-enables it.
The final run included 14 host-links tests, both daemon policy tests,
MCP, the two pinned pairing clients and strict Clippy. See
paired-hosts-integrated-88-02.log. All 478 client tests, type checking and
the web build passed (paired-hosts-web-88-01.log).

GitHub Actions 50759746927 at e81e4601 passed all ten jobs including the
previously failing browser contract. Export 78 at c759a21 had three terminal
readiness timeouts on its first run. Both focused and complete unchanged
retries passed: 819 Rust tests (24 ignored), 124 offline journeys, 28
manifests and 6,986 checksums (community-78-c759a21-retry-01.log).

The integrated CLI covered two pinned SDKs, explicit terminal stop and
restart options, changed registrations, scoped bulk deletion with saved
confirmation and retry, and onboarding on a requested port. The same run
passed 72 Rust CLI/client tests, strict Clippy and the full Hub browser
journey including desktop and narrow custom rules (cli-integrated-81-01.log).

Migration now recovers visible roots when ancestry is cyclic or unavailable.
Unpaired UTF-16 escapes in inline timeline data no longer block imports.
Held queue JSON and counters survive exactly. After the changes both
four-year tests passed including 120,000 timeline rows, 2,000 held prompts,
repeat import and forced termination before commit, before publication
and after publication. See relay-migration-83-02.log. The single-node
relay also passed the 14-test suite with frozen vectors, replacement,
route encoding, attachment recovery and pending limits, plus strict
Clippy (relay-routes-85-01.log). No multi-node qualification.

Five public SDK journeys passed on the integrated daemon, including
complete-turn negotiation, live reconnect, owner configuration, Git
worktrees, provider discovery and terminal exit. The direct provider
read now returns a correlated, redacted rejection on an unregistered
directory. Repeating a graphical close succeeds for a missing terminal
but still fails for a retiring or unreachable worker. The ordinary CLI
preserves strict lookup. See sdk-consumers-86-01.log. The SDK suite passed
476 tests on an unchanged rerun after one five-second SQLite timeout;
the isolated suite passed 15 tests (sdk-integrated-83-02.log and
sdk-sync-83-01.log).

The oversized history app fixture reproduced the row-limit failure in
the original build. A real Rust conversation with 4,203 records now
recovers its tail and older-history marker; the next turn appears once
across reload. See e7babbad. The 8 MiB limit uses the same app fallback
and has unit coverage. Explicit SDK reads and search jumps stay strict.

At c759a21 in 50756552182, core and Community passed. The browser run
reached an outdated assertion that forbade a cleanup list on the supervised
owner connection. Reproduced in ci-host-contract-81-01.log. The corrected
contract requires an empty list with and without provider discovery; the
entire host contract passed in ci-host-contract-81-02.log. Unsupervised
status still omits that field.

The Rust daemon now takes the terminal publication lock and persists the
intent through the same directory handle. It validates the descriptor,
socket and marker again after saving. Replacing even an identical
registration during preparation cancelled the reservation with zero
commits, no outstanding receipt and the original daemon still serving.
The subsequent lost-reply and explicit recovery scenarios also passed.
See terminal-race-integrated-80-01.log: 251 Rust tests (21 ignored),
the real service and shell, both pinned SDKs, Chromium restart,
usage CLI, and strict Clippy across all six changed crates.

Hub accepts a custom start, IANA time zone and one RRULE in the calendar
builder. In 48754ba7, Chromium exercised invalid rules, exhausted schedules,
a 90-minute interval, preserving an edited draft, saving and reloading,
and refusal to overwrite an existing schedule at 1100 and 390 pixels.
The Codex subscription usage transport accepts an explicitly configured
bearer environment variable. The fixed endpoint, quota projections, rejected
requests, and omission of account and credential fields passed synthetic
tests in codex-native-usage-{rust,cli}-80.log. No live subscription was used.

The unpacked c759a21 Linux desktop passed CLI targeting, identity,
reload and draft recovery in desktop-78-package-01.log. With 20 synthetic
streams, keydown to matching DOM text took 34.3 ms p95 in Electron and
33.6 ms in Chrome. See [performance](performance.md) for the complete
matched comparison, next-frame timing, and remaining display qualification.

Terminal Find now discards cached results when a replay replaces the buffer.
PR 73's search add-on requires xterm 6.1.0-beta.340; aligning the app
removed the duplicate runtime under the app. The two browser suites first
hit an obsolete Vitest import, then reproduced one stale result when the
previous contents were absent. After the fix, 52 Chromium cases passed
including Unicode ANSI matches, navigation both ways and clearing Find.
The terminal unit suite passed 90 cases, along with ten desktop tests,
Native/Wasm comparison and the PTY activity contract. See
xterm-78-qualify-01.log and xterm-78-browser-{01,02,03}.log.

Both frozen clients and Chromium exercised terminal-preserving and closing
restarts of a supervised Linux background daemon. Cancelling either dialog
left the original shell available. A reservation on a single worker socket
excluded competing launches, scripts and other closes. Dropping it released
admission; a ten-second expiry refused the stale commit without stopping
the child. The worker confirmed reaping each direct child before success.
An unidentified listener or unbound terminal prevented the entire operation.
After removing the unbound terminal, a real loopback service, its listener,
the workspace shell and worker exited, with no service relaunch.
The lost-reply fixture retained a private uncertainty record over an ordinary
restart without another commit. Only an explicit same-worker retry cleared it.
See terminal-worker-76-02.log, terminal-expiry-77-01.log and
terminal-recovery-77-01.log (107 daemon tests and strict Clippy).

Community export 75 at 317d3f0 passed 811 Rust tests (24 ignored), 122
offline journeys, 28 independent manifests and all 6,981 source checksums.
See community-75-317d3f0.log and CI run 50750733993.

PR 74's source branch failed its two checks on the earlier Hub fixture and
strict schema. Its five package updates passed a clean strict npm install,
web export, budget, typecheck, 102 relay tests (one skipped), 476 client
tests, browser startup and matcher checks. The independent GPUI manifest
passed dependency resolution only. See deps-74-77-{check,gpui}-01.log.

At 317d3f0 the release renderer and Rust host passed partial bold, inert
unfinished links, completed links, exact Unicode code blocks, two independent
ACP turns and reload in Chromium. The first assistant delta had been filed
as completed history when provider metadata caused a sequence gap. The host
now identifies the last live text delta in the same snapshot. A mid-response
reload at 1440 and 390 px retained bold and continued that exact message.
See inline-unit-75-01.log (273 tests), inline-web-75-01.log (1,211 protocol,
476 client tests, bundle budget and typecheck) and inline-reload-75-01.log.

Both source SDKs acknowledged a supervised background restart. Actual PTY
scrollback and a shell-local variable survived three replacements; the PID
and credential changed but the server ID and workspace did not. An invalid
configuration, wildcard bind, busy lifecycle lock, password session and
kill request were refused. Chromium caught the missing status capability,
then cancelled and confirmed on the same page with a fresh ticket and new
worker PID. See restart-integrated-{74,75}-01.log, restart-managed-74-01.log,
restart-chrome-75-01.log and inline-web-75-01.log.

At 84125c2 GitHub run 50748164686 failed Community qualification. Setting
umask 022 locally reproduced the same ten connector failures. Creating
the temporary homes with mode 0700 fixed all ten without changing owner
checks. See hub-permissions-75-{before,after}.log. The protocol suite also
caught a strict nested grant schema. Unknown grant options reach the Rust
host intact and are refused before mutation. See hub-forward-74-01.log and
hub-restriction-74-01.log.

Community export 73 at a24a943 passed 806 Rust tests (24 ignored),
121 offline journeys, 28 independent manifests and the exact set of
6,975 source checksums. See community-73-a24a943.log. All ten jobs in
GitHub Actions run 50743112287 passed at 00c8917.

The Rust client engine now scans appended lines while a streamed top-level
code fence remains open. Both runtime bindings agreed on openings, Unicode
content, closers and refusal paths. The two splitter suites passed all 52
cases, including edits, malformed responses, interrupted streams and exact
fallback equivalence. Release web export, bundle budget, app typecheck,
ten desktop tests and browser startup passed. See md-engine-73-01.log,
md-wasm-73-02.log, md-production-73-01.log and performance.md.

At 739ad11, Community export 72 passed 788 Rust tests (24 ignored), 115
offline journeys and all 6,952 source checksums. The first run timed out
during a Hub HTTP exchange. The unchanged journey and full suite both
passed on the same export. See community-72-recheck-739ad11.log.

Graphical Hub enrollment and execution revocation passed both SDKs,
Chromium and the managed host. The owner can register for presence only,
then separately approve up to 16 active workspaces with a new one-use token.
A real disposable Hub verified exactly the selected IDs and revision, refused
an invalid operator grant, and retained the authorized scope across restart.
A connector configured for a different workspace was refused before polling.
An archive during a delayed successful PUT left local execution paused and
no extra PUT was made. Browser tests covered cancellation, expiry while
confirming, narrow layouts, privacy, one selected workspace and a mandatory
new review. All 476 client tests passed. See hub-revoke-integrated-69-02.log,
hub-enroll-integrated-70-01.log, hub-grant-{integrated,managed,browser,archive,ui}-71-01.log.
No live deployment or customer account was used.

The worker-only checkpoint candidate at 2a9550d did not improve the
matched workload. See performance.md for the measurements and limits.
The stock policy remains in use. The new release test is recorded in
host-72-24h-01.log and host-72-24h-01.jsonl.

The Rust daemon now accepts mixed graphical close selections. Both frozen
clients received the expected results for missing, duplicated, unloaded and
live resources. Chromium declined, then confirmed, one mixed batch. Two
agents were archived and a terminal retired; the other tab survived restart.
An in-process Rust host and terminal worker enforced all six resource policy
checks, including mixed denial and approval, without returning policy details.
See bulk-close-integrated-68-02.log, bulk-managed-68-02.log and
bulk-policy-68-01.log.

Both SDKs and Chromium displayed read-only Claude and Oh My Pi jobs using
synthetic peers. Repeated and foreign rosters were ignored. A process lost
without a terminal event cleared its own jobs, not the other agent's jobs.
Neither timeline projection, saved database nor logs retained the test job
identifiers or private command text. Existing heartbeat controls passed.
The first integration attempt caught a Python fixture error and the initial
unit test exposed a task event incorrectly binding a session. See
native-journey-67-03.log, native-browser-67-01.log and bulk-policy-68-01.log.

Both SDKs received a shutdown acknowledgement before a local owner daemon
exited, and the workspace and server ID survived fresh startup. The host
refused password access, restart and implicit terminal teardown. The CLI
lifecycle checks passed. See shutdown-integrated-67-01.log for the protocol
checks and bulk-close-integrated-68-02.log for the corrected Rust suite.

The Rust host now applies loopback owner edits to agent profiles, idle
runtime cleanup and provider visibility/model preferences. Both SDKs and
two Chromium windows passed. The older SDK supplies defaults on replies
that its event path can omit; the host emits those same defaults on both.
CLI configuration and reload, provider sentinel preservation, disk conflicts,
subscription release, idle retirement and the managed host passed. A held
old discovery returned a correlated retry error after disable, while the
subscribed editor immediately received the disabled cached catalog. See
settings-{integrated,managed}-66-02.log, settings-ui-66-01.log,
catalog-revision-66-01.log and daemon-catalog-race-67-01.log.

Community export 71 at 8c512ee passed 784 Rust tests (24 ignored), 113
offline journeys, 28 manifests and all 6,947 checksums. The runner used
a broader umask: two skills tests in core and Community failed their home
permissions check in 50736905269. Explicit private fixture directories
passed all 100 daemon tests under umask 022 (skills-umask-67-01.log).

Community export 70 at b952676 finished all 110 offline journeys. The
independent tree resolved 28 manifests, passed 776 Rust tests (24 ignored)
and preserved all 6,925 checksums. See community-70-b952676.log. GitHub
run 50732575142 passed every job including browser, packages, core,
Community and all four private workspaces.

The two frozen clients passed project suggestions, repository search,
synthetic GitHub clone, deletion of a registration without removing its
checkout, and replay (project_contract_journey.py). Both also imported
synthetic Codex sessions, verified refusal cases and decoded the deletion
acknowledgement and directory removal. The graphical import response
reports null persistence, but the native handles were present in storage.
The old schemas discard the additional Pilsner delete capability. Evidence:
agent-import-65-sdk-03.log and agent-delete-65-sdk-03.log.

Both SDKs passed the five owner skill operations in a private Linux
home. Seven daemon tests including interrupted publication and preservation
of a newer state format passed with strict Clippy. The separate managed
build passed its six checks (skills-integrated-64-01.log, skills-check-64-02.log
and skills-managed-64-01.log). The app typecheck and 51 tests passed.
The initial browser test checked the toggle before the install response.
The reply-correlated run passed explicit install, canceled and confirmed
removal, uninstall, reload and Linux file access monitoring of two synthetic
legacy files (skills-browser-64-02.log). No real provider files were used.

PRs 69 and 70 failed npm ci on mismatched Metro and missing Hermes versions.
PR 70 was based on the version before the private skills fixture fix.
Run 50740239423 passed core, Community, browser and managed host at 739ad11.
The six package patches in 21417c4 independently passed a strict offline
install, browser export, native desktop bridge, Wasm comparison, both owner
settings flows and all 476 client tests (patches-integrated-64-01.log).
The isolated graph passed 99 relay and 185 highlighting tests. The native
runtime upgrade remains separate.

The owner Hub settings check passed both pinned SDKs and Chromium. The
owner reviewed the exact origin, declined a disconnect, then exercised
lost and failed responses before a 204 removed the record. A stale,
cross-socket or superseded observation cannot remove a replacement worker.
The separate CLI journey used the real Hub and connector. The UI used a
loopback stand-in. See hub-disconnect-integrated-64-01.log, hub-ui-64-01.log
and hub-disconnect-managed-64-01.log. All 45 translation checks passed.

Both frozen codecs validated the seven general exposure frames in the
Linux release and integrated debug hosts. The synthetic launcher exercised
one trusted target, profile contention, same-profile replacement, reload,
explicit subscription release, and isolation from CLI and script sessions.
The policy checks, five tunnel lifecycle tests and Clippy passed. See
exposure-integrated-64-01.log and exposure-managed-64-01.log.

The schema 27 host at a7430c6 passed both frozen clients for graphical
creation progress, subscription release and replay. A disconnected creator
and an in-flight duplicate produced one initial turn. Killing the host
during setup left a durable unknown outcome; a disabled provider left the
saved agent without a prompt-start event. The upgrade fixture replayed
both schema 26 directory and Git worktree creations twice without repeating
setup or either prompt. The earlier binary restored its pre-upgrade backup.
See host-integrated-63-01.log. The two daemon policy tests, 32 storage tests,
nine migration fixtures and strict Clippy passed (rust-integrated-63-01.log).
The separate managed build passed six tests and strict Clippy
(managed-integrated-63-01.log).

The same host passed pairing issuance and redemption on both frozen SDKs,
the relay and the desktop owner path. Chromium also exercised disabled
relay handling, explicit generation and copying, read-only redemption in
a separate home, replay rejection, screen closure and storage checks. The
web build passed a clean strict offline installation of 2,361 packages,
typechecking, 63 app tests, five tunnel client tests and four browser
tests. Matching, neighboring, stopped and differently named services were
checked using real listeners and a synthetic forwarder. The password,
onboarding, attachment, upload and provider option contracts passed. See
app-integrated-63-01.log, browser-integrated-63-01.log and
host-integrated-63-01.log.

GitHub run 50728479796 passed core, browser, managed host, Community and
the overall check at bacdde0. Export 68 reproduced the nested worktree
stack overflow fixed by 61dc345. Export 69 stopped in the heartbeat Stop
fixture when the update preceded its reply. The test now requires exactly
one of each in either order. Both orders passed in background-order-62-01.log.

The second matched checkpoint comparison retained the current high-water
policy. See performance.md for timing and limits. The 24-hour release
workload at 5af5ee4 timed out (host-63-24h-01.jsonl). A fresh run with
the same binary, unchanged deadlines and bounded failure diagnostics also
timed out. The longest writer wait was 28.965 s (host-67-24h-01.jsonl).
No native or live account qualification
is implied by these synthetic workloads.

Both pinned SDKs changed and cleared a local password and received scoped
server-info updates. The existing CLI test passed offline and live edits,
competing changes and restart (password-59-03.log). Two Chromium owner
windows observed set, change, reload and removal without sharing a long-lived
credential. The restored Codex picker also passed using the same ticket
helper (owner-browser-59-02.log). The production bundle and typecheck passed.
A cold translation scan exceeded the unit timeout; the two suites passed
59 tests on rerun without relaxing deadlines (password-ui-unit-59-02.log).

The integrated Linux editor journey used the two pinned schemas to
exercise list and open, exact arguments, a desktop owner ticket, password
denial, trust revocation and rejection of nested, special and linked files
(integrated-host-59-04.log). This used a synthetic executable. The six
managed-host checks and strict Clippy passed (managed-host-59-04.log).

Both pinned SDKs discovered only the matching tunnel profile, opened it,
reused it and closed it using synthetic forwarding. The replacement survived
replay of a previous close. The service journey passed restart and shutdown
(tunnel-59-03.log). No public service was exposed.

Run 50723105452 at 0cb9bfc passed packaging, Community and all four
private jobs. The browser check read a count of one after heartbeat
deletion and reload (smoke-background-work.mjs). Chromium now waits for
the live zero-count workspace update and a new directory response on
reload. Both were present in heartbeat-resync-59-01.log.

The 30-minute host rehearsal passed 30,170 exact turns and two restarts.
Both subsequent nine-minute mixed runs preserved all deliveries and
receipts. The candidate cut sampled WAL peak by 34.9% but completed 8.5%
fewer turns. The latency regression is open. See the checkpoint comparison
in performance.md for revisions, distributions and evidence files.

Community export 67 at 110ed26 passed 749 Rust tests (24 ignored),
101 offline journeys, 28 independent manifests and 6,887 checksums before
and after execution (community-67-110ed26.log). This predates heartbeat
inventory, PR-source worktrees and the background checkpoint candidate.

Both pinned SDKs listed and stopped heartbeat work, observed scoped events,
checked rejection of stale and foreign tokens and survived a restart
(background-host-55-01.log and background-summaries-55-03.log). The
automation v5 migration, private snapshot and same-second reactivation
passed 28 tests. The offline watch journey at 217a1d5 verified list,
stop, replacement at the same URL, password-reader token omission and
targeted notice withdrawal with forge networking disabled. A queued
unrelated message survived. Six managed-host tests and Clippy passed
(background-managed-55-02.log).

Chromium checked automatic, prompt-free agent track requests and explicit
management details on the same host, plus live CLI creation and deletion
and reload (background-browser-55.log). The schedule UUID is matched to
the exact Pilsner agent ID. The sequenced workspace count, updated browser,
reader-safe WAL trim, writer shutdown and two crash journeys also passed
together (integrated-host-56-01.log).

The two legacy PR checkout forms use the trusted, approved HTTPS origin
and keep the exact detached commit on retry. A changed origin between
discovery and fetch was refused. An offline real Git fixture, policy
tests, two pinned worktree clients, schedule recovery, child histories
and strict Clippy passed (background-integrated-55-02.log).
The Codex child parser also recovers a verified final text suffix and
ignores ambiguous and duplicate completions (provider-child-text-54-final.log).

Run 50718417346 at fe212c3 passed core, browser, Community and the four
private jobs. Packages failed on a Rustup component sync. The exact
minimal Rust image plus the repository toolchain file reproduced the
failure without networking. Selecting the installed compiler and disabling
auto-install made the same locked release probe build and run offline
(package-rust-selection-56-03.log). Compose, Helm and 16 packaging and
routing tests passed (package-routing-56-01.log). Four medium dependency
alerts remain, no critical or high.

Native Codex child support at 87498e6 passed two pinned SDKs, scoped live
updates, stable titles, parent isolation, revocation, page boundaries,
stale cursors, multi-turn continuation and restart. The 25 to 26 upgrade
retained host identity and operation receipts, and the original v25 CLI
restored the pre-upgrade backup. All nine import cases passed
(children-visible-52-04.log). The managed-host suite and Clippy passed
(children-managed-52-01.log). Two pinned clients also parsed new child
running, text and completed events and fetched the matching delta from
a cursor (children-live-52-05.log). Chromium opened the two named children,
verified distinct messages, reloaded the parent and reopened child
history (provider-children-browser-52.log). The provider was synthetic.

Expo matcher graph 1ccff0a, integrated at 61414e9, replaced glob 13 on
nine parent paths. Clean strict installation, Expo, Metro, type checking,
473 client tests, production export, real-host Chromium, native engine,
renderer checks and the unpacked Linux desktop passed (client-expo-glob-53
logs). Launching the secondary Electron process under Xvfb required the
same test-only sandbox override as the first process. The baseline and
candidate both lack the React Native Jest preset dependency; direct Expo
configuration helpers passed. Callback-style glob 6/7 remain in the graph.

Both pinned SDKs created, listed and archived local Git worktrees,
resumed an existing provider session and cancelled an idle agent
(legacy-pinned-51-06.log). The raw journeys also verified dirty checkout
preservation, replay after host restart, unknown handles, archive restore,
active interruption and held queues. Resolved policy denials, CLI reload,
graphical host contract, formatting and strict daemon Clippy passed
(legacy-combined-51-04.log). Six managed-host tests and strict Clippy
passed (legacy-managed-51-02.log). The 0.20.1 schema drops branch and
baseBranch from workspace replies while the newer schema retains them.

Graph 707cb7e brought the GitHub count to five medium alerts (two glob,
ts-deepmerge, GLib and RSA). Core, browser, Community and Enterprise jobs
passed on 106bacf before the superseding push cancelled the remaining jobs.

GitHub at 106bacf reported eight medium Dependabot alerts, zero high or
critical, down from 32. The next scoped glob and minimatch changes at
18e6424 (integrated as b0549a0) passed real Expo, Sucrase, Electron ASAR,
oclif and ESLint consumer checks. The 53 renderer checks, app typecheck,
production web export and Chromium passed (client-glob-50 logs). The
Linux unpacked package matched all staged artifacts and 83 renderer
files, and passed restart, dispatch, draft recovery and profile isolation
in Xvfb (desktop-glob-50 logs). No production sandbox or installer test.

One SQLite sync fixture exceeded five seconds during concurrent builds.
A clean rerun passed before edits. The fixture now uses the host WAL and
NORMAL settings, reuses prepared statements and tracks sequence numbers
without a full scan per write. All 473 tests including cold reopen, strict
offline install and both matcher and archive consumers passed together
(client-integrated-51-01.log). The timeout is unchanged.

The first concurrent release rehearsal passed 2,093 exact synthetic turns,
2,133 authenticated connections and 559 receipt replays over two restarts.
See [performance](performance.md) for sample boundaries and high turn latency.
The long stability gate remains open.

Checkout status passed the 0.20.1 and 0.21.3 SDKs with a local repository,
a stored worktree base, diverged branch names, an upstream removed from
the cache, disabled remote actions and a redacted origin. Neither status
nor local refresh contacted Git remotes. Branch and remote journeys,
checkout, forge and discard policy tests and the workspace bridge passed
(checkout-facts-48-02.log). Both SDKs, the full graphical contract and
strict Clippy passed after applying per-recipient filtering to legacy
edit notifications (checkout-legacy-48-03.log). The older Zod decoder
drops worktreeRelativeCwd; its fast decoder and raw reply retain it.

The two pinned SDKs pushed and pulled an exact ref against a disposable
bare Git repository (remote-journey-47-01.log). A fixture executable
substituted a file transport for an approved HTTPS URL. A dropped reply
after a successful push remained uncertain across restart and never
sent the next commit. Dirty work, a different push URL and divergence
were rejected. Five transfer tests, four forge policy cases, the locked
build and strict Clippy passed (remote-integrated-47-01.log), along with
the six managed-host tests (remote-managed-47-01.log). This does not
qualify authentication against a live SSH or HTTPS origin.

Run 50709665874 at 4a61e2b passed all ten jobs.
Client graph 7cacdb4, integrated at f89f564, moves the three archive
consumers to tar 8.1.10, EAS to diff 8.0.4 and legacy UUID consumers
to 11.1.1. A clean script-enabled offline install under strict peers,
the three archive round trips, a native addon build and all 473 client
tests passed together (client-combined-49-01.log). The separate
client-qualify-47 logs cover 1,210 protocol tests, 102 relay tests (one
skipped), app type checking, 33 draft/Wasm tests, production web export
and Chromium reconnect with a synthetic agent. No native app store build
or live service was involved.

At the same graph, the packaged Linux x64 Electron 44.12.2 directory
contained the verified renderer, addon, CLI, worker, automation and MCP
binaries. Xvfb exercised target dispatch, live updates, verified daemon
restart, unsent draft recovery and profile isolation with an offline
fixture (desktop-qualify-47-package.log and desktop-qualify-47-smoke.log).
Production sandbox behavior and installers remain unqualified.

The standalone client suite formerly imported a removed server, a deleted
usage plugin and an optional TS loader. The 15 sync cases now run against
a test-only peer with a SQLite reopen check. Child processes exercise
the compiled client. The full suite now runs in the browser CI job.

Community export 66 at d97faf6 passed 710 Rust tests (24 ignored), all
95 offline journeys and 6,854 checksums (community-66-d97faf6.log).
Discard passed the two pinned SDKs, the independent mixed-selection and
restart journey, three daemon policy tests, all workspace tests, previous
stash recovery and strict Clippy (discard-integrated-46-01.log). Six
managed-host tests and strict Clippy passed (discard-managed-46-01.log).
An unrelated staged change would enter the stash index parent even if
not selected, so the host refuses such a batch before mutation.

The local merge journey exercised a registered linked topic checkout and
its base. Both SDKs replayed ordinary and squash merges, a merge from
base and a conflict after restart and later commits, without changing
files or Git refs. Revoking either checkout blocked a new write and
replay (merge-integrated-45-01.log); all six managed-host tests and
strict Clippy passed (merge-managed-45-01.log). An ignored-file collision
reproduced with Git's ort strategy despite `--no-overwrite-ignore`. Both
directions now preflight the two trees against untracked and ignored paths.
The shared guard passed all eleven native merge cases, both policy tests,
the two SDK replays and strict Clippy (merge-shared-guard-45-02.log).

All ten jobs in run 50706326770 at 242b6b9 passed, including packaging
and the same-size edit regression on the CI filesystem.

Graphical GitHub creation, merge and the two auto-merge routes passed
offline with synthetic command tools. Both SDKs exercised all three merge
operations and replayed a PR create after a branch switch and host restart.
A late authorization denial prevented the write; missing acknowledgments,
changed input and revoked replay did not send an additional mutation.
Both merge capability envelopes were checked against trusted and untrusted
registrations (forge-facts-44-01.log). The forge tests, four daemon policy cases, pinned SDKs, independent
journeys and strict Clippy passed (forge-integrated-44-01.log). Six managed
host tests and strict Clippy passed separately (forge-managed-44-01.log).

Schema 25 was exercised against a preserved schema 24 binary, including
pre-upgrade restoration and the original host and workspace receipt
(forge-merge-43-01.log). The simulated v21 fixture needed to remove the
newer table. Storage passed after that correction (forge-receipts-43-03.log).
The independent staging path initially stopped at v24; all nine import
cases and strict Clippy passed after including migration 25
(migration-forge-44-02.log).

Export 65 at 242b6b9 passed 694 Rust tests (24 ignored), all 92 offline
journeys and 6,840 source checksums (community-65-242b6b9.log). GitHub
run 49945771831 passed browser, packages and private jobs. The core and
Community failures were the folder isolation case described below.

The two pinned clients each exercised all six graphical forge reads with
a synthetic GitHub CLI, with networking disabled and with matching and
mismatched repositories. The first integration exposed a dropped `kinds`
filter. With the filter preserved, the raw journey, both SDKs, three
policy tests and strict daemon Clippy passed (forge-wire-42-02.log).
A blocked read did not block a ping on the same socket. Revocation and
configuration reload discarded late results. Authorized subscribers saw
the refreshed PR while restricted subscribers received local Git only.

Both pinned SDKs passed branch rename, manual checkout refresh and
changing the comparison base of a managed worktree. Staged, unstaged
and untracked edits survived the rename. Changing the base reclassified
commits without moving HEAD, and unavailable bases were rejected. The
initial test expected the local command's `id`; managed creation returns
`workspaceId`. Both corrected fixtures passed (branch-wire-41-02.log),
as did a restart replay after selecting a different current branch
(branch-replay-41-01.log). Six managed-host tests passed (managed-trees-41-01.log).

Export 64 at 0ae5142 passed 680 Rust tests (24 ignored), 90 offline
journeys and 6,833 source checksums (community-64-0ae5142.log).
CI 49945771831 at fa51b4d got past the prior Community image and
download failure. Both core and Community found the same failure in
interrupted directory isolation: three replacement bytes could have
the same stat fields as three original bytes. Both folder operations
now compare file contents as well as names and metadata.
The integrated build passed the explorer journey, strict Clippy and
306 daemon, bridge, storage and workspace tests (integrated-trees-41-01.log).
The tests simulate equal timestamps and sizes, check the pre-unlink
digest, and preserve a concurrently recreated destination. Preflight
refuses more than 128 MiB of content before moving a folder.

The session transfer passed 126 daemon and bridge tests, strict Clippy,
and both pinned SDKs (large-transfer-39-01.log). Clients received a
byte-for-byte match beyond the 8 MiB editor limit. The raw socket test
read 9 and 10 MiB files concurrently, checked conditional revisions,
reconnected after a partial read, and truncated a 63 MiB file after
FileBegin. The daemon rejected the short read without FileEnd and served
another file on the same socket. A client without binary negotiation
kept its original JSON behavior (large-transfer-negotiation-39-01.log).
The integrated tests include checkout policy revocation before stash replay.

In run 49941379209 the browser and private checks passed. The legacy
packaging builder lost a content digest after compiling the managed
application. Package recovery recognizes only the two observed missing
intermediate signatures and rebuilds once without the cache. Seven
simulated package tests and routing checks passed (legacy-package-recovery-39-01.log).
This is not a successful container smoke run.

Both pinned SDKs listed, saved and restored a stash at its original Git
index. The integrated build, strict Clippy and 292 daemon, storage,
workspaces and bridge tests passed (checkout-stash-38-01.log). Six managed
host tests also passed (managed-stash-38-01.log). The extended journey
used only disposable Git repositories and verified a tracked edit,
untracked bytes, conflicting pop, index preservation, mismatched request
IDs and restart after completed, failed and uncertain operations
(stash-replay-38-01.log).

Export 63 at eb36dfa passed 670 Rust tests (24 ignored), all 88
offline journeys and 6,824 checksums (community-63-eb36dfa.log).
On the separate CI filesystem, the same-size edit test returned an
unchanged timestamp and file identity. Downloads now compare a SHA-256
digest at issue and redemption. The full bridge suite, HTTP journey and
strict Clippy passed, as did a deterministic equal-stamp regression
that changes the final byte outside the MIME sample (content-download-38-01.log,
content-stamp-38-01.log). The CI Community job lost an intermediate Docker
image during the legacy build. That builder now skips the intermediate
cache for its two offline steps. A runner repeat remains required.

Git history passed both pinned SDKs and a separate loopback fixture,
11 bridge tests and strict Clippy (checkout-history-37-01.log). Six
managed-host tests also passed (managed-checkout-37-01.log). The SDKs
verified the commit groups, renamed file and first-parent merge patch.
The independent fixture exercised an initial commit, a divergent base,
unknown refs, rejected paths, binary-only changes and unregistered roots.
The native tests cover cached remotes and protected renames. No live
Git service was contacted. The previous integrated daemon and bridge
run passed all 119 tests (workspace-wire-36-01.log).

Both pinned SDKs negotiated binary diff subscriptions and consumed
legacy JSON and binary updates (workspace-wire-36-01.log). Previously
the SDK rejected a full revision missing the body of an empty text file.
The two-socket test reproduced a separate bug: legacy cancellation of a
file watch also stopped an unrelated diff with the same ID. Typed release
now keeps both namespaces separate. Both directions passed, along with
same-size edits, recreation and socket ownership. The same run validated
the provider catalog and usage frames against both pinned versions with
no vendor calls (subscription-live-36-01.log).

The Rust download handler passed 118 daemon and bridge tests and six
managed-host tests (browser-download-35-01.log, managed-download-35-01.log).
The live codec and HTTP tests passed for both pins, including refusal
of a different Origin, one-use retrieval, zero bytes, an 8 MiB-plus
file, replaced files, restart, archive and password rotation. The policy
fixture verified that denying the resolved workspace invalidates the
grant and that restoring access cannot revive it. See
explorer-codec-live-35-02.log and download-policy-36-01.log.

Export 62 at 05e3ee9 passed 664 Rust tests (24 ignored), 86 offline
journeys and 6,818 checksums (community-62-05e3ee9.log). This is the
first complete export after the Hub fixture changes. It predates downloads.
In CI 49935855783, eight jobs passed before the final managed image
build rejected Debian repository signatures. The managed host now
uses the same signed package layers as Community. Package and routing
checks passed locally (package-layers-36-01.log); the image still needs
an independent smoke run.

The Linux explorer passed 276 Rust tests, strict Clippy and the locked
build (folder-integration-34-01.log). The final private-stage guards passed
52 workspace and bridge tests plus explorer, workspace, project and upload
journeys (explorer-wire-34-01.log). The WebSocket fixture failed at the
missing directory copy on the baseline. It now copies nested files and
dotfiles, preserves siblings, removes a nonempty copy and refuses operations
on protected parents even after the nested workspace is archived.

GitHub's Community and core jobs passed at 6b1006d (49935855783).
The separate local export 61 passed Hub connection but stopped at the
setup wizard's 12-second wait for the initial Hub schema. Five Hub journeys
now share the 60-second listener deadline and passed on that same binary
(hub-setup-startup-34-01.log). The shorter interactive prompt deadline is
unchanged. This is not an independent full pass for export 61.

At e018947 the locked build, formatting, strict Clippy and 286 Rust tests
passed (bundled-final-33-01.log). Eight integrated journeys exercised the
Goose and Hermes model and policy selectors, Hoplite and Antigravity
profiles, generic ACP, Muse permissions and images, Hub CLI deployment
and enrollment, and MCP activity. The Goose fixture confirmed provider
selection before setting a model with a slash in its ID, including on
resume. Wrong or rejected settings sent no prompt. No vendor sign-ins
were used. All 20 original bundled components now have implementation
evidence; this does not certify full compatibility.

The Hub CLI, login and enrollment journeys passed, together with 256
Rust tests and strict Clippy (approvals-and-hub-32-01.log). All 21
database cases, ignored by the offline suite, passed against PostgreSQL
16.16, including the composed route and revoked grant tests
(composed-pg-32-01.log). The temporary engine stopped after cleanup.
CLI validation, deployment and replay exercised the shared routing
choice with disjoint grants; invalid choices reached no provider
(hub-compose-cli-32-01.log).
The Muse live approval fixture, image regression, CLI permits, MCP
permissions and log checks passed (muse-permit-host-32-01.log).
Changing stages invalidated the first request. A rejected decision could
not return a successful resolution. This used no live vendor account.

At 657b173 CI 49931598726 stopped the Hub enrollment test after 15
seconds. It must allow three separate HTTP operations to finish. Export
60 at afe9dfa stopped on an unconfirmed daemon shutdown after the MCP
activity assertions. The fixture now allows up to 55 seconds to release
the host lock, reports stops over 15 seconds and checks the child's exit
and endpoint removal. The same exported binary passed with one observed
18.3-second shutdown. The integrated binary and lifecycle, host and Muse
journeys also passed (fixture-shutdown-32-01.log). This focused rerun
does not qualify the entire export.

Muse image support at 63c8947 passed the locked workspace build, six
provider tests and four offline journeys (native-images-31-01.log).
The native peer received the mixed and image-only inputs in order. The
host refused SVG before creating an agent. The fixture confirmed no
echoed image data in raw logs. This is not vendor qualification.

Bundled ACP and Muse activity passed the locked workspace build, strict
Clippy and 276 Rust tests (muse-and-acp-integration-30-01.log). Six journeys
passed on that binary, including native quota refresh and both graphical
provider fixtures (native-provider-wire-30-01.log). Earlier related checks
covered 275 tests and 12 journeys including MCP, modes and schedules
(bundled-acp-29-01.log and bundled-agent-journeys-29-01.log).

Hoplite remained idle for host, project-only and opted-out queries. Its
workspace setup kept a single opaque identity in the graphical timeline.
Antigravity returned separate model controls, classified skills, and
recognized a fragmented terminal diagnostic while retaining quoted prose.
One exact manual quota refresh ran a synthetic CLI; broad refresh did not.
Muse reported thread totals, last context usage and tool status across
restart. No tool payloads, native errors or provider accounts were used
outside the disposable fixtures. The separate managed host passed all
six tests, strict Clippy and formatting (managed-bundled-30-01.log).

Independent Community export 59 at 72a3bb1 passed 622 Rust tests
(23 ignored), all 81 offline journeys and the exact 6,794-file source
inventory (community-59-72a3bb1.log). This covers offline upload
maintenance and predates the native Muse changes. All ten GitHub
jobs passed at 7125846 (49927340018).

Muse Code now uses MSP instead of ACP. At e40cdf8 the locked workspace
build, strict Clippy, formatting and 265 tests in six crates passed
(native-muse-28-01.log). Five CLI journeys passed (muse-cli-28-01.log).
The Muse shim stayed idle before opt-in, listed models without opening
a session, accepted the chosen mode and effort, and resumed after a host
restart. Replaying the creation receipt sent no additional prompt. Missing
cursor data stopped the next launch before submission. Usage tests cover
synthetic Muse and Antigravity quota reports. No real provider ran.
The separate Enterprise host passed formatting, strict Clippy and all
six tests (managed-native-28-01.log).

Independent Community export 58 at 7125846 passed 616 Rust tests
(23 ignored), all 80 offline journeys and the exact 6,790-file checksum
inventory (community-58-7125846.log). It includes single-agent deletion,
but predates upload maintenance. The final owner CLI for upload maintenance
passed strict Clippy, the locked build and the original retention journey
(upload-owner-cli-27-03.log).

GitHub run 49922656392 at 955054c passed all ten jobs, including both
jobs that timed out in the previous run, the browser and package tests.

Offline upload inspection and pruning passed 277 Rust tests, strict
Clippy and five journeys (upload-retention-27-02.log). The fixture
published seven images on a real loopback connection and protected
active, archived, queued and backup-only references. Dry runs, missing
state, locked homes, invalid settings, damaged and linked snapshots,
age selection, repeated pruning and unchanged database digests passed.
The earlier lint pass caught a redundant borrow in a fixture, corrected
before these checks. No operator upload store was accessed.

At f1632db the locked graphical protocol accepted `delete_agent_request`,
the correlated `agent_deleted` reply and a sequenced directory removal.
The second client received no unsolicited updates. Reconnection returned
the identical removal and sequence (delete-graphical-codec-26-01.log).

Single-agent deletion passed 293 tests across storage, automation, daemon
and CLI plus the real CLI/graphical journey (idle-agent-delete-26-02.log).
The first fixture had incorrectly treated the archived-only list as the
full inventory; it now checks both. The expanded journey covered heartbeat
refusal, same-ID retry after restart, a second observer and reconnect at
the previous sequence. A separate policy test revoked permission at
commit and on replay. Strict Clippy, malformed operation keys and five
related journeys passed (delete-reconnect-26-01.log, delete-policy-26-01.log,
delete-receipts-26-01.log). The independent managed-host workspace passed
format, strict Clippy and all six tests (managed-delete-26-01.log).
No live provider sessions were used.

Independent Community export 57 at 955054c passed 609 Rust tests (23
ignored), 79 offline journeys and the exact 6,784-file checksum inventory
(community-57-955054c.log). This includes the password and MCP script
checks, local onboarding, ACP owner settings and manual schedule replay.
It predates the agent deletion changes.

The host checks a browser's bearer offer only once. A failed bearer
cannot be followed by a different password hello on that socket.
The MCP script fixture now confirms the fixture HTTP service before
checking Pilsner's health report. Strict Clippy, the locked build and
all six affected journeys passed (browser-auth-scripts-25-01.log).
The Hub fixture now bounds post-kill reaping separately from graceful
shutdown; both login and connection checks passed locally.

The clean workspace install used the committed npm lock and resolved stale
local Vitest and Markdown dependencies. Production export, app typecheck,
27 picker cases, one selected client contract, Chrome shared-checkout
import and the per-file size limit passed (workspace-locked-deps-24-01.log,
workspace-locked-verification-24-01.log). No dependency edits were needed.

The ACP owner profile and refreshed usage projections passed strict Clippy,
152 tests and four journeys (owner-settings-usage-25-01.log). The onboarding
and schedule pass covered 84 Rust tests, six journeys and strict Clippy
(onboarding-schedule-25-01.log). A real MCP schedule reply was withheld for
11 seconds after host acceptance. Replay after restart created no new branch.
The local CLI budget for manual schedules and scheduled worktree creation
now covers the host RPC plus connection and shutdown. Other ordinary
commands retain the 10-second deadline.

Export 56 at 9d7a6e3 is incomplete. The first attempt timed out waiting
for a manual worktree receipt. That journey passed in isolation, but a
second attempt timed out reaping the Hub process. CI 49918164745 also
reported deadlines in the rejected browser password and MCP script
checks. The dependency graph run 49918164821 passed both jobs.

The integrated provider, storage, daemon, catalog, usage and CLI pass
completed 350 Rust tests, strict Clippy and the locked workspace build
(history-controls-24-01.log). Five CLI journeys exercised concurrent
reload, changed summary part boundaries, replay after restart, import,
and quota reporting (history-journeys-24-01.log). The freshly built
app selected a new workspace and imported another saved session into
that same workspace when two IDs shared one checkout. Chromium observed
no new turn (workspace-scope-web-24-01.log and workspace-scope-chrome-24-01.log).

The full password rotation pass included replacing an external file at the
same path, no-op reload, rejected malformed and conflicting sources, Ctrl-C
restoring terminal state, and continuity of the local-owner socket.
Strict Clippy and the locked build passed (daemon-password-build-23-02.log).
The six-crate run passed 249 tests (one helper ignored) and eight journeys
before the harness used a wrong filename for the last usage check
(daemon-password-integration-23-02.log). The corrected usage CLI journey
and the new competing-edit PTY case passed (password-conflict-usage-23-01.log).
The managed-host suite passed all six tests again (managed-password-23-02.log).
ACP split selectors and MiniMax quotas use synthetic fixtures only.

GitHub run 49912426195 at 73d93a2 passed all seven scheduled jobs. The
preceding run at c284536 was cancelled. Independent Community export 55
at c284536 passed 592 Rust tests (23 ignored), 75 offline journeys,
6,773 source checksums and 28 standalone manifests (community-55-c284536.log).

The integrated ACP selector, terminal hooks, one-use daemon invitations
and initial interactive password editor passed strict Clippy, the locked
build, 221 Rust tests (one helper ignored) and eight Linux journeys
(daemon-password-integration-23-01.log). The managed host passed format,
strict Clippy and six tests with its independent lockfile
(managed-password-23-01.log). Fixtures used local providers and loopback.

At 0e129a8, the integrated CLI, daemon and storage passed strict Clippy,
the workspace build, both authorization tests, three CLI/daemon journeys,
the Chrome picker and the pinned project and directory contracts
(project-removal-integration-22-02.log). The earlier combined suite passed
263 tests before Clippy rejected a deprecated atomic method in a new test
(import-workspace-22-01.log); the rerun uses the current Rust API.
Fresh placement verified a failed history read leaves no extra workspace,
two racing imports return a single agent, and restart recovers both
ordinary and fresh receipts with the provider disabled. The Chrome
fixture opened the selected history in a separate workspace without
submitting a turn. Project removal covered a delayed snapshot, denial at
admission or commit, stable replay, live subscription and reconnect cursor.
Only an empty project registration can be removed.

One OpenCode variant inventory fixture timed out during the first combined
provider run. The same binary passed separately without deadline changes.
With two test threads, 167 usage, storage and provider tests passed plus
strict Clippy on six crates (picker-hostwide-21-02.log). The owner policy
fixture also passed for host-wide discovery (picker-grants-21-02.log).

At 53ce186, the scoped and host-wide picker journeys passed against
the freshly exported application and a synthetic Codex provider. The
CLI and Chrome checks include an unregistered path, an archived path,
two registered checkouts, search, and omission of already attached
threads. See picker-hostwide-21-01.log for the individual commands.

Community export 54 at 4fc4589 passed 576 Rust tests (22 ignored),
75 offline journeys and 6,766 source checksums in an independent tree
(community-54-4fc4589.log). This predates the picker and schema 24.
The same revision passed all ten jobs in GitHub run 49903434460, including
the browser, packaging, independent Community and private workspace checks.

The combined picker and host check passed 326 Rust tests (one helper
ignored), five journeys, build and strict Clippy for six crates
(picker-integration-21-02.log). The registry guard was exercised using
competing processes and a real encrypted loopback link. A fresh web build
and Chrome passed selection, transcript restoration and filtering after
reload using synthetic provider history and one-use desktop tickets
(picker-web-clean-21-01.log). This is a browser check, not a native
desktop or vendor account qualification.

The schema 24 check used a preserved v23 CLI and its matching terminal
worker from b0dc127. After upgrading, the prior CLI restored the backup
with identical server ID and workspace creation receipt. The CLI, reload
and Chrome import journeys passed with 154 storage, migration and provider
tests (two ignored) and strict Clippy (session-upgrade-24-01.log). See
performance.md for the historical session index measurement.

Native Codex attachment: the daemon policy test rejected a password-only
connection and a denied owner before provider execution (first test in
codex-import-final-01.log). A new private-failure assertion initially ran
on the older binary and failed. After rebuilding, both CLI aliases, the
graphical protocol, identical failure messages for two different causes,
restart with Codex disabled, replay and the concurrent reload journey
passed, along with format, parity validation and strict Clippy for six
crates (codex-import-redaction-02.log). No turn was submitted. All provider
responses came from fixtures. Live accounts and tool-rich imports remain open.

The combined host, history and Hub check passed 293 Rust tests, eleven
CLI/daemon journeys, strict Clippy and a workspace build
(host-integrated-20-01.log). This covers local registry metadata,
Hub URL and credential precedence, login, connection and delivery, and
concurrent Codex reload with a public summary. The follow-up encrypted
pairing and MCP directory checks covered disable, enable and removal,
including state after restart (codex-import-build-01.log).

Main d65a81e passed the core and independent Community jobs in GitHub
run 49896429841. The preceding e961400 job had one stale Hub fixture
caller after the login helper changed its return type. Local Community
export 53 at e961400 was interrupted during compilation and has no result.

Production website 08 (Worker a3b9eaa9-696b-4c03-9680-465beea664ed,
source e961400) matched the export on both domains: 55 pages, 13 other
assets and six excluded routes (site-live-08-01.log). The 55-page LAN
preview on 47862 is read-only. The five-width Chromium, Firefox and
WebKit passes are site-browser-16d.log and site-matrix-16.log. The
separate Rust service passed 57 desktop and phone routes, including a
dropped submission, retry with the original UUID, and durable storage
(site-integrated-billing-16.log). The offline CLI guides and local article
search share the public registry.

The production HTML check verified one GTM-K257HMPM bootstrap and the
CSP hash on every page including 404, with no published mailboxes.
The published Google script generated one intercepted page view for
G-H38C23M24D on each of three sample routes; the campaign slug survived
and private sample fields were absent (site-analytics-browser-07.log).
No test hit went to the Analytics reporting endpoint.

The first live form test on deployment 07 returned 503 before storage.
workerd rejected the redirect mode used for Siteverify even though Node
accepted it. Deployment 08 uses manual redirect handling and refuses
non-success responses. A deliberately invalid proof reached the expected
403 in production. Nine offline Worker cases, a workerd/D1 round trip
with fake verification and the analytics checks passed in
site-workerd-ci-16.log. The recipient is verified and the apex MX remains
Microsoft 365. On December 16 the owner submitted again and confirmed
receipt in the shared inbox. A metadata-only D1 check showed exactly one
saved inquiry, one sent, zero queued and zero uncertain. The original 503
created no receipt. No message contents were read for this check.

At 5d38c67 the integrated Hub, project bundle and usage suites passed
95 tests; all 20 PostgreSQL cases ran separately. The CLI journey sent a
selected named agent through the connector, checked model and thinking
options, and observed a single provider invocation on replay. The changes
include migration 13 and Claude legacy/scoped quota reconciliation. See
hub-routing-integrated-01.log and hub-routing-pg-01.log.

CI 49880321178 timed out after a Hub approval. A synthetic clock discrepancy
reproduced the 20-second timeout; this does not prove the cause on that
runner. At 124c0e3 a poll up to 100 ms early defers without compounding
backoff or releasing a grant. Normal and skewed runs passed with the original
limit. The integrated CLI journey, SQLite unit checks and PostgreSQL suite
passed (hub-login-retry-19.log and hub-login-pg-19.log).

Community export 52 at cec4b47 passed 565 Rust tests, 22 ignored, and
all 72 offline journeys. Its 6,754 source checksums matched before and
after (community-52-cec4b47.log). GitHub Actions runs 49884628055 and
49884628058 passed at 86cef36, including resolved dependency submission.

At cec4b47 the combined provider, runtime and usage suites passed 54
tests plus format and strict Clippy (providers-kimi-acp-01.log). Synthetic
ACP peers exercised load, resume-only, rejected replies and history during
setup. Kimi used fixed destinations, explicit environment selection and
loopback fixtures for quota windows, denied redirects and redacted errors.
Neither suite used vendor accounts.

The independent GPUI lock now selects css-what 8.1.0 under css-select 5.2.2.
The client has a separate app ID, storage, icons and launcher. The suite
passed 48 tests and skipped 17 driver checks (gpui-platform-03.log). The
25,560,900 byte production Metro bundle copied 27 assets; its indexed
map listed 6,763 sources, the shared layout and the GPUI viewport, with
no WebView. Metro fell back to file resolution for RN feature flags and
Expo CoreModule. A bundle does not qualify a native binary or installer.

Run environment settings passed five real-binary journeys using synthetic
providers, 110 migration and storage tests with two ignored, and strict
Clippy (run-env-01.log). The follow-up policy test confirmed that only
names reach policy and remote assignments fail before launch. The storage
test confirmed matching-provider access after backup and restoration
(run-env-scope-02.log). Values reside in the private host database and
backups, not public agent rows.

Community export 51 at 2f6d872 passed 558 Rust tests with 22 ignored and
71 offline journeys. All 6,749 checksums matched before and after the
run (community-51-2f6d872.log). The subsequent 93d3bb2 scoped css-what
update passed a clean Expo 57 install, typecheck, selector checks, 49
icon tests, Metro web build, Chromium and Android/iOS Hermes exports.
These are bundle checks only. GitHub closed three primary client alerts;
three others identified the independent GPUI lockfile.

The structured run journey covered inline and file schemas, local references,
rejection before launch, the Codex turn payload, ordinary follow-ups, bounded
corrections, timeout and permission handling. Replaying a successful key after
an unrelated question and restart returned the original answer and kept the
later message intact. See run-schema-followup-01.log and run-schema-replay-01.log.
The latter passed 124 Rust client, storage and migration tests with two large
fixtures ignored, six CLI journeys and strict Clippy. The CLI, runtime and
providers passed 87 tests in run-schema-integrated-01.log; the managed host
passed six in run-schema-managed-01.log. These are synthetic providers.

The decoder change in 2838f0b passed a clean Expo 57 install, TypeScript,
160 navigation tests, a production web export and Chromium. The scoped
query-string bridge uses the ESM default from decode-uri-component 0.5.1.
33771d2 updated only Vite to 7.3.8. It passed a clean install with all 15
patches, TypeScript, 1,210 protocol and 160 navigation tests. The repository
marked alert 382 fixed following the push. The open count on the default
branch was 38, with no critical alerts. Native qualification remains open.

The isolated run journey uses a disposable Git origin and synthetic Codex.
It passed a new branch from a local base, a custom slug, shorthand,
existing branch, detached pull request and separate local workspace.
Replay preserved the agent, branch and provider journal after restart;
changed inputs and inherited launch conflicts created no extra work. An
initial debug stack overflow was fixed by boxing the checkout future.
The four CLI and workspace journeys passed in agent-run-isolation-03.log.
The extended recipe conflict case, strict Clippy, 54 storage tests and the
authorization fixture passed in agent-run-isolation-05.log.

Independent Community export 50 at 92c07b1 matched all 6,741 source
checksums before and after testing. All 28 manifests resolved in the
export; 542 Rust tests passed with 22 ignored. All 68 offline journeys
passed, including watch unsubscribe, without retry. See
community-50-92c07b1.log. This snapshot predates the scoped agent run.

At 9d9701e, usage, Hub and CLI passed 132 Rust tests with 20 ignored,
strict Clippy, formatting and the list, inspect and run journeys. See
agent-run-hub-usage-01.log. The separate Hub Chrome run exercised minute
and hour previews, saved occurrence review and preserving unsaved YAML.
The 18 schedule tests cover DST and overdue interval phase. Grok native
request handling used a loopback fixture only. Kimi remains fixture-only.
CLI presentation trims model names consistently without changing raw IDs.

Scoped `agent.run` passed five CLI journeys: inherited placement and
parent attribution, model conflicts, labels, quiet and raw receipts, held
turn timeout, keyed replay, OpenCode variants, image prompts, restart and
MCP creation (agent-run-scoped-01.log). One resolved-resource denial
test, 42 CLI tests, 54 storage tests and strict Clippy passed
(agent-run-policy-01.log). The additional directory and visibility check
verified that -d, --background and --detach preserve visibility and
--hidden explicitly hides the agent (agent-run-flags-02.log).

Website production 05 (bfe3b739-b40a-4837-b190-f15cda49a13d) includes
four host operations guides and linked breadcrumbs, a responsive comparison
table, copyable sample prompts and a 1200 by 630 social card. On the first
edge check /workflows returned different bytes. After propagation, the
normal DNS path to both domains matched all 49 pages and 13 assets; six
excluded or unknown routes on the apex returned 404. See site-publish-05.log,
site-edge-05.log and site-live-05-both.log. LAN 12 verified all clean routes
and the files with their preview headers in site-preview-12-lan.log.
Chromium, Firefox and WebKit passed five widths including the compact
column switcher and both clipboard paths (site-build-12.log and
site-matrix-12.log). The separate billing build passed its offline test,
strict Clippy and all 51 routes on desktop and mobile Chromium
(site-integrated-billing-12.log). One external test was ignored.

The Linux forge watch journey passed admission, deduplication, checks,
restart and unsubscribe (watch-storage-01.log). A single-thread test
delayed disk publication, cancelled the initiating future and proved
that a second reader could acquire the lock only after the file was
published (watch-cancellation-01.log). Strict daemon Clippy passed in
watch-strict-02.log. Live forge and native OS qualification remain open.

The static site at https://pilsner.app grew from nine pages in production
03 (5140363b-f26d-40cd-9eb5-2164f905e7d7) to 45 in production 04
(67477f34-cd8c-4cd3-a844-cfd7e535fe03). The comparison finder covers
Pilsner and twelve alternatives. New pages include eight tutorials,
seven provider guides and six worked examples. Both public domains use
the same static Worker; canonical links point to the apex. Production
preflight and Wrangler dry run passed. All sitemap pages and 12 additional
assets matched over HTTPS; six private or unknown paths returned 404.
See site-preflight-04.log, site-publish-04.log and site-live-04.log.
LAN preview 10 passed the same route inventory and its own header checks.
Chromium exercised the offline export at 320, 390, 768, 1024 and 1440 px
(site-build-10.log, site-preview-10-lan.log). No account or checkout
service was deployed. Analytics is deferred.

Agent reload on Linux passed the two CLI journeys, simultaneous WebSocket
and CLI recovery, policy tests, the MCP lifecycle journey and the Chromium
archive/restore flow. A stalled synthetic Codex read left its socket able
to answer a ping and agent lookup. The clients shared one provider read,
an external turn with a repeated prompt appeared once, a restart did not
duplicate it and changed native identity left the original rows intact.
See agent-reload-integrated-02.log. A prior Chromium run had timed out on
the initial reply before refresh; agent-reload-browser-02.log and the final
integrated run passed. The scoped lookup suite passed five tests, the
reconciliation store three, Codex adapter seven and managed host six.
See agent-reload-01.log (storage only; its later queue assertion was fixed),
agent-reload-storage-01.log, agent-reload-clippy-02.log and
agent-reload-managed-01.log. Strict Clippy and format checks passed.

Export 49 at b5bfd06 passed 534 tests with 22 opt-in skips, 28 independent
manifests and 6,734 source checksums. The first 49 journeys passed before
a local command timeout on watch unsubscribe. All 17 remaining journeys
including that case passed on the same export and binaries. See
community-49-b5bfd06.log and community-49-b5bfd06-retry.log. GitHub's
dependency submission 49847728359 passed both jobs. The next core run
49852900911 failed at a tunnel fixture where a foreground sleep could
delay TERM handling until the kill deadline. The helper now waits in the
shell and writes to a descriptor opened before readiness. The original
deadline and process-exit assertions remain. All three cases and 40 more
shutdown runs passed in tunnel-term-race-02.log.

Community export 48 at 73aadf8 passed 529 Rust tests with 22 opt-in skips,
66 offline journeys (including the graphical clone wire), 28 independent
manifests and 6,731 source checksums. See community-48-73aadf8.log.

The Linux repository picker passed 17 Rust checks, including three daemon
socket tests, six separate managed-host tests, formatting and strict Clippy.
Chromium displayed recent repositories, found a private match once and
registered its SSH clone alongside a pasted HTTPS URL. Synthetic GitHub CLI
responses covered signed-out, missing, disabled, failed and successful
lookups. Denied and disabled requests launched no tool. See
repo-picker-01.log, repo-picker-managed-01.log and repo-picker-browser-01.log.
No live account was used.

GitHub run 49847728216 failed in core because the clone journey needs Node
for its graphical socket. Commit 1a48970 routes it to the browser image;
the independent Community job retains the same journey. Routing tests,
both shell syntax checks and the complete offline clone journey passed in
clone-ci-routing-01.log.

Linux GitHub cloning passed with a disposable local Git repository.
The CLI and graphical protocol exercised shorthand HTTPS and SSH, pasted
URLs, replay across restart, changed-key conflict, existing files, failure
cleanup and invalid remote redaction. Closing the socket during Git did
not cancel accepted work. Stopping the daemon interrupted Git, removed its
private staging directory and retained the interruption on restart. The
policy fixture denied both request forms before changing disk. The
Chromium Clone tab registered exactly one project across a reload with
no new agent or workspace. The initial 36 workspace tests, both storage
tests, three CLI/daemon unit tests, final ten directory/policy cases,
six managed-host tests, formatting and strict Clippy passed. Some suites
overlap. See clone-files-02.log, clone-stage-01.log, clone-integrated-01.log,
clone-shutdown-01.log, clone-managed-01.log and clone-chromium-01.log.
Live GitHub accounts and non-Linux platforms were not used.

Community export 47 at ee76e8a passed 521 Rust tests with 22 opt-in skips,
65 offline journeys, 28 independent manifests and 6,724 source checksums.
See community-47-ee76e8a.log. GitHub run 49839617230 for the website
and input changes at 79b1944 passed ten jobs.

Project workflow discovery passed 111 Rust tests, all three project,
manual and export CLI journeys, strict Clippy, formatting and 20 isolated
PostgreSQL cases. The menu lists permitted project workflows alongside
standalone triggers. The PTY cancelled without dispatch at both prompts,
and an answered choice replayed through CLI flags with no extra provider
turn. Read and dispatch permissions stayed independent. The database
engine was stopped. See hub-project-menu-integrated-01.log and
hub-project-menu-postgres-01.log. At 62bcd51 GitHub run 49835438394
passed ten jobs.

LAN preview 06 expands the four-page site with five original field guides,
a second interactive Atlas example, a machine counter and CLI instructions.
The reference review looked at the public Onyx and OpenEmployee sites for
how they present deployments and practical examples. No external scripts,
customer claims, pricing, or account dependencies were imported. Chromium,
Firefox and Linux WebKit exercised nine public pages at five widths, verified
links and section navigation, and checked the two interactive examples.
The service passed its eleven-route Chromium desktop/mobile check, local
Rust tests and strict Clippy. No live checkout ran. All 20 served files
matched the static export; all nine clean page paths worked. Account,
sales and API paths returned the public 404. See site-content-06-final.log,
site-content-06-service-01.log and site-content-06-lan.log.

Community export 46 at 54f6cfd passed 517 Rust tests with 22 opt-in skips,
65 offline journeys, 28 independent manifests and 6,723 source checksums.
See community-46-54f6cfd.log. GitHub dependency run 49835438497 for
62bcd51 passed both jobs. The repository still reported 40 open alerts
(22 high, 17 medium, one low), including 22 high alerts on tar.

Typed project inputs passed 68 Rust tests, two CLI journeys, strict
Clippy, formatting and all 20 PostgreSQL cases. Invalid object inputs
left run and receipt counts unchanged. A corrected delivery used the
same key once and replayed after restart. A nested prompt file rendered
typed defaults and explicit CLI values. The fixture engine was stopped.
See hub-project-inputs-01.log and hub-project-inputs-postgres-01.log.

Community export 45 at 62bcd51 passed 513 Rust tests with 21 opt-in
skips, 65 offline journeys, 28 independent manifests and 6,723 source
checksums. See community-45-62bcd51.log. GitHub run 49751368613 for
64e75ef passed.

Project prompt partials passed 107 local Rust tests, strict Clippy,
formatting and the CLI-to-connector journey. The synthetic provider saw
the exact deployed UTF-8 and line endings. Editing an unused file kept
the same version, an edited include took effect only after deployment,
and replay of either revision produced no additional turn. The initial
parser test caught an empty document accepted as a default mapping;
the corrected parser passed all four cases. All 19 PostgreSQL cases
passed, including read-only validation of missing, duplicate, malformed,
oversized and unreferenced partials. The fixture engine was stopped.
See hub-partials-parse-02.log, hub-partials-integrated-01.log and
hub-partials-postgres-01.log.

Community export 44 at 64e75ef passed 507 Rust tests with 21 opt-in
skips, 65 offline journeys, 27 independent manifests and 6,720 source
checksums. See community-44-64e75ef.log. GitHub run 49748362863 for
4345b46 passed all ten jobs.

Multi-workflow deployment passed 101 local Rust tests, the real connector
journey, formatting and strict Clippy. An invalid second workflow did not
change the active version. Both prior prompts ran once and replayed the
original receipts after restart. A queued schema 11 SQLite job survived
migration. A separate routing case verified independent workers, reordered
files and correct historical names. All 19 PostgreSQL cases passed, including
the routing case, and the fixture engine was stopped. See hub-multifile-02.log,
hub-multifile-activity-01.log and hub-multifile-postgres-01.log.

Community export 43 at 4345b46 passed 506 Rust tests with 21 opt-in
skips, 65 offline journeys, 27 independent manifests and 6,719 source
checksums. See community-43-4345b46.log. At 746352c GitHub run 49746189045
passed all six selected jobs; packaging was skipped by path routing.

Optional idle deadlines passed 71 local Hub and connector tests plus
the real project and standalone connector journey. The tests covered
first claim, active periods without output, repeated idle observations,
an advancing cursor, restart, lease recovery, exact expiry and stale
completion. The final activity queries passed the focused Rust suite
and Chromium run-detail checks. Browser label fixtures used controlled
detail responses; both database suites checked the real response shape.
All 19 PostgreSQL cases passed, including migration, timer cleanup and
project compatibility. Clippy and formatting passed; the temporary engine
was stopped. See hub-idle-cleanup-01.log, hub-idle-details-01.log and
hub-idle-postgres-02.log. The focused Rust tests overlap the local suite.

At 746352c, Community export 42 passed 501 Rust tests (20 opt-in
skips), 65 offline journeys, 27 independent manifests and 6,716 source
checksums. See community-42-746352c.log. The preceding e99881b push
passed all ten CI jobs in run 49742786676.

Project workflows retained model, mode and thinking settings through
installation, dispatch and restart. A queued job kept its older revision's
settings when a new revision was installed. Three SQLite contracts, the
full Linux connector journey with synthetic Codex, strict Clippy and
formatting passed, followed by 18 isolated PostgreSQL tests. The temporary
engine was stopped. See hub-bundle-options-01.log and
hub-bundle-options-postgres-01.log.

At e99881b, Community export 41 passed 497 Rust tests with 20 opt-in
skips, 65 offline journeys and 6,716 source checksums. See
community-41-e99881b.log.

Hub provider controls passed 40 Rust tests, strict Clippy, formatting and
four CLI journeys. The wizard offered a cached mode and omitted explicit
settings for the default choice. Missing either connector grant stopped
dispatch before provider execution. With both grants, the synthetic Codex
turn received high effort, the saved agent retained review mode and high
effort after restart, and replay sent no second prompt. The initial project
test compared a relative deployment path to an absolute path; the corrected
assertion checks the exact path from the project root. See
hub-runtime-controls-01.log and hub-runtime-controls-02.log.

CI 49739943090 at 5ee7e42 passed 10/10. The subsequent retry-guidance
change passed 34 CLI tests, strict Clippy, formatting and five journeys.
The lost-reply fixture accepted one POST, closed before replying and
recovered the same receipt when the user supplied the original key.
Rejected inputs got different correction advice. A mismatched receipt,
an HTTP 503 containing private fixture text, disabled and nonmanual
triggers and a missing explicit project produced distinct diagnostics
without printing the remote body. See hub-run-retry-01.log and
hub-run-retry-02.log. Parity: 428 verified, 127 implemented,
983 inventoried and 85 excluded.

Fresh-home Hub setup passed 34 Rust CLI tests and five Linux journeys.
The fixture started with a running daemon, a synthetic model and no
workspace. Both the direct and resumed paths granted only the selected
checkout. Each declined action left exactly the earlier approvals in
place, with no provider launch or prompt. A scoped approval via the local
decision API saved a login that worked on restart. This is a local HTTP
fixture, not a remote identity-provider test. See hub-onboarding-integrated-01.log;
after removing an unused import, the expanded sign-in fixture, strict
Clippy and formatting passed in hub-onboarding-integrated-02.log.

Community export 40 at 5ee7e42 passed 496 Rust tests (20 opt-in skips),
64 offline journeys, 27 independent manifests and 6,713 source checksums.
See community-40-5ee7e42.log.

Interactive manual Hub runs passed 95 Rust tests, strict Clippy, formatting
and four Linux CLI journeys. The first unit run had a single-quoted YAML
escape instead of a control character. The first PTY check conflated
persisted invalid submissions with cancellations. After correcting those
fixtures, cancelled and stale selections wrote no receipts, a valid retry
returned the original run and rejected submissions never queued work.
Local Slack and Discord starter setup also passed actor matching and exact
export. This did not contact the providers. See hub-run-integrated-02.log
for Rust tests and hub-run-integrated-03.log for the completed journeys.
The 18 opt-in PostgreSQL cases passed separately, including trigger
pagination and durable manual dispatch. See hub-run-postgres-01.log.
The temporary database engine was stopped afterwards.
Parity inventory: 428 verified, 126 implemented, 984 inventoried and 85 excluded.

At 725bfca, CI 49736090660 passed all ten jobs. The matching Community
export 39 passed 493 Rust tests with 20 opt-in cases skipped,
63 offline journeys, 27 independent manifests and 6,710 exact source
checksums with two Cargo build jobs. See community-39-725bfca.log.

Guided Hub setup passed 30 CLI tests, strict Clippy, formatting and two
real-binary journeys. A PTY selected a registered workspace, local GitHub
origin, configured model and one authorized username. Cancellation, wildcard
refusal, local-only default, concurrent edit, symlink, remote revision
conflict and byte-identical deployed export passed without launching the
provider. Matched logout at 6188034 also preserved a different Hub's worker
and kept both records on an unconfirmed disconnect. See hub-init-integrated-02.log
and hub-logout-matched-02.log. Parity: 427 verified, 125 implemented,
986 inventoried and 85 excluded.

LAN preview 05 on Meshify port 47862 fixed a narrow Firefox Docs grid
that widened the page to 459 px. All four pages matched the exported bytes
in Chromium, Firefox and Linux WebKit at 320, 390, 768, 1024 and 1440 px.
The demo, mobile code scrolling, local links, contact links and asset
checks passed. All 15 served files matched the export. The archive also
contains the deployment headers. See site-lan-firefox-01.log for the
original failure, site-matrix-05-lan.log for HTTP and site-preview-test-05-01.log
for local files. Linux WebKit is not an iOS device test.

At ef16a5e CI 49732813276 passed 10/10. The preceding run at 74c93f0
was superseded; its dependency submission 49730915268 passed. Export 38
at ef16a5e initially failed three provider fixtures during heavy I/O stalls.
The same export and unchanged deadlines then passed all 13 provider stream
tests separately and the full 490-test workspace (20 opt-in cases skipped),
62 offline journeys, 27 independent manifests and 6,706 source checksums.
See community-38-ef16a5e.log and community-38-ef16a5e-r2.log. Do not count
the isolated 13-test rerun twice.

Hub schema 10 and worker permissions passed 91 Linux tests, strict
Clippy, formatting and all 18 isolated PostgreSQL cases. A running connector
stopped after revocation, and a lost acknowledgement was reconciled after
restart with exactly one PUT. The project dispatch and restart journey
passed. See hub-grant-suite-01.log, hub-worker-grants-pg-01.log,
hub-grant-journeys-01.log and hub-grants-lost-reply-01.log. The private
engine was stopped. The ledger has 427 verified, 119 implemented, 992
inventoried and 85 excluded entries.

Community export 37 at 74c93f0 passed 489 Rust tests (19 opt-in cases
skipped), 62 offline journeys, 27 independent manifests and 6,702 checked
source files. See community-37-74c93f0.log.

At `293a5b0` the Unix CLI and connector passed 90 local Hub, CLI and
connector tests, formatting and strict Clippy. All 17 isolated PostgreSQL
tests passed, including authenticated self-revocation and job interruption.
The temporary engine was stopped. Real-binary fixtures covered saved
identity-only and workspace-bound registrations, a synthetic Codex dispatch,
lost acknowledgment with restart, redirection refusal, CLI login isolation,
normal revocation, failed offline disconnect and explicit local-only removal.
Evidence: hub-worker-integrated-03.log, hub-worker-control-pg-01.log,
hub-worker-journeys-02.log and hub-worker-authorization-03.log.
An initial shared-file error changed the oversized login diagnostic;
the original public error was restored and the check now passes.
Parity: 427 verified, 118 implemented, 993 inventoried, 85 excluded.

At 257262e CI 49728115734 passed all ten jobs. Export 36 at 95234dc passed
488 Rust tests, 18 opt-in cases skipped, 61 offline journeys, 27 independent
manifests and 6,696 checked source files. See community-36-95234dc.log.

At 95234dc Hub schema 9 passed all 60 local tests, Clippy, formatting,
all 16 isolated PostgreSQL cases and the Chrome approval-to-registration
journey. Concurrent redeemers produced one worker. Expiry, rollback on
name conflict, issuer revocation and an identity-only worker unable to
claim a queued job all passed. The private engine was stopped.
Evidence: hub-enrollment-local-01.log, hub-enrollment-postgres-01.log,
hub-enrollment-browser-01.log. The endpoint is marked implemented pending
upstream interoperability. The ledger now counts 427 verified, 112
implemented, 999 inventoried and 85 excluded.

The browser benchmark in 680e554 exercised the optimized a116c13 host,
worker, WASM and fresh Expo production export. All 300 measured key echoes
and 2,020 synthetic agent deltas matched. See [performance](performance.md)
for raw result identity, methodology and the remaining presentation gate.

At a116c13 CI 49724846620 passed 10/10 and dependency submission
49724846594 passed 2/2. Export 35 passed 481 Rust tests with 17 opt-in
cases skipped, 61 offline journeys, 27 independent manifests and 6,688
source checksums. See community-35-a116c13.log.

Hub schema 8 and browser-approved CLI login at 70e7752 and 03336eb passed
80 local CLI and Hub tests, all 15 opt-in PostgreSQL cases and strict
Clippy. Two concurrent transactions produced exactly one credential.
Approval expiration, denial, scope limits, revocation before and after
collection, restart and private origin selection passed. Chrome verified
the branded approval page, code removal, explicit button choice, form
clearing and a 390px viewport against the real Hub. The separate CLI
fixture logged in to two servers and logged out of just the active one.
Evidence: hub-authorization-integrated-01.log, hub-login-postgres-01.log,
hub-real-browser-login-01.log, hub-login-brand-01.log and hub-login-cli-02.log.
The private database engine was stopped after qualification.

At b1a7196 the Rust CLI exported 51 authored triggers across three pages,
preserved disabled definitions, rejected mixed-origin pagination and
checked all conflicts before publication. All 23 CLI tests, the export
journey and the extended typed run journey passed in hub-export-cli-03.log.

At 0788d45 CI 49721168396 passed 10/10 and dependency submission 49721168413
passed 2/2. Export 34 passed 473 Rust tests with 16 opt-in cases skipped,
59 offline journeys and 6,674 source checksums. See community-34-0788d45.log.
The isolated Expo 58 migration passed a clean offline npm install, all
14 patches, typecheck and 378 tests across nine suites, including 139
workspace layout cases. See evidence/expo58-migration-handoff-03.md for
the isolated source commit ce7ed3b and separate dependency graph.

At 6cc973d the Rust CLI, Hub, connector, daemon and a synthetic Codex
process exercised project listing, dry run, standalone and project
installation, a denied install, revision selection, restart and replay.
A second delivery passed a prompt file plus three typed inputs and checked
the actual agent message. All 72 local CLI and Hub tests, formatting and
strict Clippy passed. During the first heavily loaded build a desktop
fixture read a missing endpoint without reporting the launch result. The
three desktop tests passed on their own and in the normal combined run.
The test now reports launch failure first. The cause of the original
missing endpoint is not confirmed. See evidence/hub-rust-cli-01.log,
hub-rust-cli-02.log, hub-typed-delivery-01.log and hub-typed-integrated-01.log.

At ad1853d the full Hub suite passed 49 local tests (one was also run
separately) and all 14 disposable PostgreSQL tests. Directory access, key
revocation, integration metadata, webhook rotation, restart and organization
isolation passed. See evidence/hub-scoped-api-01.log, hub-resources-01.log
and hub-resources-pg-01.log. The temporary engine was stopped.

At 9b45e9a CI run 49717555863 passed all ten jobs. Independent Community
export 33 passed 460 Rust tests, 59 offline journeys, 27 local manifests
and all 6,663 source checksums before and after the run. Fourteen opt-in
tests were skipped. See evidence/community-33-9b45e9a.log.

The Expo 58 fixture now passes typecheck, production web export, Chrome
navigation, the delayed History API probe, 29 focused unit tests and eight
Chromium tests. See evidence/expo58-web-qualification-02.md. The private
fixture is separate from the production graph and native qualification.

The Expo 58 fixture passed 36 focused checks, pointer capture probes,
clean application and reversal of six ported patches, and offline iOS
and Android source generation using the SDK 58 template. See
evidence/expo58-patch-ports-01.md. Native compilation and device checks
remain open; production still uses the Expo 57 graph.

Through edd6ce8, 45 local Hub and connector tests passed, with all 12
opt-in PostgreSQL cases then passing in isolated databases. Strict Clippy,
formatting and the parity ledger passed. A new standalone trigger no
longer shadows retries of accepted project deliveries. Project authority
changes during renewal or completion durably invalidate the old lease;
restoring the grant cannot settle that run. The Chrome activity journey
checked historical workflow names, project filters, shared URLs, and
clearing details and filters on organization change. See
evidence/hub-grant-activity-integrated-01.log, hub-lease-activity-pg-01.log
and crates/hub/tests/events-browser.mjs. The temporary engine was stopped.

Hub schema 7 and the bounded manual project API passed 42 local Hub tests,
11 isolated PostgreSQL cases and strict Clippy. Two connector tests verified
workspace binding and lost acknowledgments. The end-to-end test installed
one workflow, polled the enrolled connector, dispatched to a local Rust
daemon using a synthetic Codex process, restarted the daemon and confirmed
one prompt and one completion after replay. See evidence/hub-install-integrated-03.log,
hub-install-pg-02.log, hub-project-binaries-01.log and hub-project-end-to-end-01.log.
The test is now in the core CI and Community export suites.

At 4f35f15 the fifth full CI run since runner repair passed 10/10
(49712574328), and dependency submission passed 2/2 (49712574324).
Independent export 32 passed 457 Rust tests, 58 offline journeys, all 6,658
checksums and 27 local manifests. Twelve opt-in tests were skipped. See
evidence/community-32-4f35f15.log. Expo 57.0.34 installed cleanly in an
isolated fixture with all 14 patches and 16 config tests; other parent
paths keep the alerts open (evidence/expo57-parent-review-02.log).

Linux terminal activity passed the pinned codec with controlled PTY children.
The two same-directory workspaces kept separate status, inputs and attention.
Legacy and owned notifications, finished-only clear, visible focus, duplicate
reports, interruption and daemon reattachment passed. The next input request
arrived after reconnect without replaying the old finish. The storage worker
reported 90 passing tests. Workspace Clippy and all six managed-host tests
passed. See evidence/terminal-activity-host-02.log and
evidence/terminal-activity-managed-01.log. Installed provider hooks and other
platforms still require qualification.

The same host run verified project icon revisions, including missing images,
paired bytes after an edit, reset to automatic, custom priority and restart.
The app branding at d07a180 passed 27 client checks and byte-identical asset
regeneration in the worker checkout. Icon Composer and Android prebuild
resources were checked without claiming native installer qualification.
Preview 04 passed browser checks on its LAN URL at 390 and 1440 pixels,
including the demo and all four public pages (evidence/lan-site-check-04.log).

The owner selected the gold-and-brown glass logo. Static preview 04 passed
all four pages at five widths (320-1440 px). The Rust service passed its
six-route Chrome checks on desktop and mobile, including local sample account
and sales tests. The preview ZIP contains only the public files. See
evidence/pilsner-app-site-04.log and evidence/glass-service-01.log.
GitHub CI 49704108822 passed all ten jobs on e7364b5, including core,
packaging, browser and the independent Community build.

The 21st schema and foreground turn changes passed 197 local Rust tests
across storage, importer and daemon (two opt-in tests skipped), and strict
workspace Clippy. The v20 binary restored its pre-v21 backup and replayed
the same operation. Four physical clients checked modern, legacy and
selective delivery, shared identity, explicit release, visible focus,
manual changes without alerts, failure dismissal and restart. A separate
permission journey confirmed the live request remains actionable after a
clear. Evidence: attention-rust-integrated-01.log, attention-routing-wire-01.log
and attention-routing-wire-02.log. OS push delivery remains unqualified.

Export 31 at e7364b5 passed 448 Rust tests, 58 offline journeys, 27 independent
manifests and 6,644 source checksums (12 opt-in tests skipped). The app now
shares the existing esbuild 0.28.2 binary; a TypeScript transform and an
offline npm dry run passed. See community-31-e7364b5.log and esbuild-pin-01.log.

Schema 20 adds durable agent read state. All 84 storage tests, workspace
Clippy, the workspace build and six managed-host tests passed. The v18 and
v19 Linux binaries each created a host that upgraded to v20; both restored
their previous backups and replayed the original receipt. See evidence/
workspace-attention-integrated-02.log (Rust steps), ws-state-managed-01.log
and ws-state-upgrade-01.log.

The frozen codec and live host verified workspace marks, scoped clears,
mixed success, legacy batch atomicity, filtered updates and two restarts.
The wider journey also verified pending permissions after both clear calls.
Its Git setup took 17.7 seconds under contention, beyond the previous
six-second fixture budget. Only the worktree request uses a 65-second wait;
the synthetic provider start now polls by elapsed time. See evidence/
workspace-attention-wire-01.log and workspace-attention-host-06.log.

Community export 30 at 20b0520 passed 445 Rust tests, 58 offline journeys
and 6,640 source checksums (12 opt-in tests ignored). CI 49697529459
passed all ten jobs at e8ed679 and graph submission 49697529443 passed
both jobs after the runner repair.

At 308af2a, two loopback clients verified a revision-only update and a
separate download of the same custom PNG. The legacy root request continued
to use the repository image. The upload survived a restart; clearing it
restored the repository image without altering the file. Invalid images,
private host paths and archived-only projects were refused. Chromium
exercised the picker and sidebar at cfab1ac. See evidence/icon-live-updates-01.log
and evidence/icon-browser-01.log. Automatic lookup does not have a durable
cache revision; SVG, APNG, animated WebP and some ICO layouts are not supported.

All 81 storage tests and six managed-host tests passed, as did 13 importer
and four icon decoder tests (two optional importer cases excluded). The
Linux v18 package at e75b507 created a workspace in a disposable home.
The new binary upgraded it to v19, retained the server ID and replayed the
original creation receipt. The old binary restored the automatic pre-upgrade
backup to an empty home and replayed the same receipt. See evidence/icon-storage-01.log,
evidence/icon-managed-01.log, evidence/icon-migration-01.log and
evidence/upgrade-v18-v19-01.log.

The toolchain changes were verified on remote main at e8ed679 before
closing #6, #35 and #36. The broader npm and Expo changes remain separate.

Community export 29 at eceb562 passed 433 Rust tests, all 58 offline
journeys and 6,632 exact checksums; 12 opt-in tests were ignored. See
evidence/community-29-eceb562.log. The subsequent directory identity,
Git reclassification and npm updates have separate evidence below.

GitHub [49689631789](https://github.com/Pilsner-AI/Pilsner-Private/actions/runs/49689631789)
passed all ten jobs at 3592092. The next Dependabot npm group (#65) failed
before tests: React Native 0.89.0 conflicts with Metro's 0.86.3 override.
At 733a821 the compatible Noble 2.5.0 and AJV 8.20.0 subset passed a clean
npm 11 install, 1,210 protocol tests, 26 workflow tests and 102 local relay
tests, including three local encrypted journeys (evidence/relay-local-26-01.log).
One public relay test was excluded. Keep zod-aot at 0.20.4: 0.21.9 rejected
valid payloads in 28 protocol cases.

The graphical client now adds projects on a fresh Rust host and opens a
provider-free workspace. Contract tests cover nested paths, alias reuse,
concurrent opens and one-level directory creation. The policy tests cover
canonical scope, denied writes, restart and replay. Chromium checked the
same workspace ID after reconnect through the saved loopback name.
See evidence/onboarding-complete-01.log, evidence/onboarding-chromium-02.log
and evidence/project-directory-receipt-01.log.
At 0473633 and 0101cc9 a replaced child directory was refused, Git
initialization preserved existing IDs and a concurrent registration was
reused only after confirmed creation. See evidence/directory-identity-01.log
and evidence/onboarding-replay-01.log.

At 3f36979 the project editor reads and saves registered roots. Two clients
racing to save produce exactly one winner. The regression at a51a71d
preserves fractional millisecond tokens that previously decoded one f64
step away. Chromium checked setup changes, Git warnings, preservation of
legacy files and unedited fields, conflict reload, and malformed input.
Six managed-host tests passed. See evidence/project-config-integrated-02.log,
evidence/project-config-managed-02.log and evidence/project-config-browser-01.log.

At aa0a97d all 41 Hub tests and ten isolated PostgreSQL 16.16 cases passed.
Two independent connections validated the same project bundle without
changes to triggers, revisions, receipts, runs or audit rows. See
evidence/hub-register-pg-build-01.log and evidence/hub-project-pg-01.log.
The private Docker engine was stopped after verifying empty inventories.

Rust 1.100.1 passed all five production workspaces and Wasm. Node 26.15.0
and npm 11.21.3 passed a clean install, all 14 patches, protocol (1,210),
relay (99, four opt-in skips) and Chrome (18). The Linux x64 unpacked
desktop at e75b507 passed the restart, draft and profile journeys using
the same Xvfb limitations as aab3a07. See evidence/tc11001-core-03.log,
evidence/desktop-web-node26-e75b507.log and evidence/desktop-package-e75b507.log.
Standalone host diagnostics omit content and private identifiers; lifecycle
and recovery tests passed in evidence/operational-log-integration-01.log.

Community export 26 at cccd108 passed 412 Rust tests, 58 journeys and 6,614
checksums (11 opt-in tests ignored). Export 27 exposed a premature ACP pipe
close. be6c9b1 now drains bounded output within the original deadline.
Export 28 exposed abnormal WebSocket EOF on Node 26. At d5e40ce the host
flushes its close reply. Node 22 and 26 both observed a clean close with
code 1000 (evidence/websocket-close-01.log).

GitHub run 49682996641 at 997f5c9 passed all ten jobs, including the
previously failing sender contract. No checkout or temporary storage error
recurred. The five-workspace dependency submission passed in 49682996679.

At 86c4cf9 the running Linux desktop followed a verified Rust daemon restart,
received a newly registered workspace, retained an unsent message and reloaded
at the new endpoint. Rust tests covered a stopped daemon, same-address
restart, changed address and substituted identity. Concurrent old-address
ticket requests were rejected. See evidence/desktop-restart-host-01.log,
evidence/desktop-restart-renderer-01.log and evidence/desktop-restart-package-01.log.
The test used the same Linux Xvfb sandbox arrangement as aab3a07.

At 95c3f65 synthetic Codex snapshots, a local owner and a denied policy
covered the opt-in suggestions path. See evidence/project-suggestions-integrated-01.log.
No real provider profile was read. Community export 25 at 3f089d1 passed
407 Rust tests, skipped 11 opt-in tests and passed 57 offline journeys and
6,609 exact file checksums. See evidence/community-25-3f089d1.log.

Desktop package 07334eb on Linux x64 passed the CLI-to-running-window
journeys for agent prefixes and registered workspace and project paths. A
typed draft survived a full quit, a fresh window and a same-profile launch;
the synthetic provider received no submission. A second profile started
in client-only mode without access to the first profile. See
evidence/desktop-workspace-package-01.log and evidence/workspace-open-release-01.log.
The same Xvfb and OS sandbox limitations as aab3a07 apply. Files are served
from a fixed application origin rather than a different HTTP port per launch.
Opening an unregistered directory, native Apple and Windows installs, and
automatic recovery after a live daemon restart are not covered.

Standalone trigger installation (ead5e64) and manual dispatch (b88cced)
passed 40 Hub tests and all nine isolated PostgreSQL cases. Independent
connections submitted duplicate requests; receipt IDs, audit counts,
versions and worker outcomes were checked after reopen. The private engine
was stopped. See evidence/hub-manual-postgres-01.log. Selected native YAML
and standalone triggers do not cover project-based Hub configuration.

The pushed 997f5c9 lockfiles included the upgrades from #39 and #51-62.
Those superseded PRs were closed. GitHub run 49682996679 resolved and
submitted the five Cargo graphs. The 2a77b00 subset of #63 passed 350 app
unit, 142 Chrome and eight plugin tests in a clean worker. Keep React
Virtual at 3.13.21: 3.14.34 regressed scrolling in three tests. Community
export 24 passed 405 Rust tests (nine opt-in skipped), 56 journeys and
6,602 exact source checksums in evidence/community-24-aab3a07.log.

At aab3a07 the Linux x64 unpacked desktop started a Rust host in a fresh
home with providers disabled. The renderer authenticated without a password
prompt, refused a different endpoint, showed workspaces created by the CLI
after reload, and attached to the same PID and server ID after a full quit.
All four packaged binaries matched the release build. A custom renderer
received no local bridge. Electron 44.12.2 ran under Xvfb in the offline
SSD sandbox, with Electron's OS sandbox disabled only for this test. This
does not qualify an installed sandbox, Windows or macOS. See
evidence/desktop-package-{web,linux,managed}-01.log. The first run exposed
loopback address normalization; a later run exposed Chromium descriptors
still held by the detached host. The scoped dial fix and the Unix inherited
socket regression passed. See evidence/desktop-isolation-tests-01.log.

The same run passed 38 Hub cases with org-scoped validation of configured
native connections (b9526d0) and two Rust bridge journeys. Seven opt-in
PostgreSQL tests were skipped. The earlier integrated workspace passed
404 Rust tests, skipped nine, and verified sender handoff and ticket IPC in
evidence/desktop-integrated-core-01.log. GitHub run 49668108117 passed the
umask-sensitive lifecycle checks but failed the synthetic sender's outdated
wrong-host diagnostic. The reproduced failure was fixed in 0ab0713.

At e3b7850 the permission journey held a SQLite writer while the provider
acknowledged a decision. The accepted decision disappeared from pending
requests before the delayed write completed. See evidence/permission-delay-before-01.log
and evidence/permission-delay-after-01.log. Community export 23 passed 399
Rust tests, 56 journeys and 6,595 source checksums in evidence/community-23-e3b7850.log.

Vitest 5.1.2 and its browser peers passed a clean install, 1,210 protocol
tests, six benchmark cases and 19 Chrome checks. Five additional plugin-tab
cases failed; the first also failed with Vitest 4.1.12. Compatible Glob and
Minimatch patch upgrades passed lock regeneration, 16 Expo config cases
and file matching through three dependency paths. The combined app build,
typecheck, 24 MiB limit and native/Wasm comparison passed in the package run.

Community export 22 at 1aa8d6b built from 27 independent manifests and
passed 396 Rust tests, 56 offline journeys and 6,592 exact source checksums.
See evidence/community-22-1aa8d6b.log. This export predates Hub schema 6.
The permission suite added in 8f89a28 passed in the isolated worker tree:
both denied operations left the checkout untouched, and an authorized
copy and setup ran only once.

Hub schema 6 at 6bb1b5f and 2c62924 passed SQLite migration and listing
checks plus all seven PostgreSQL cases, including a v5 upgrade with
260 trigger identities and 520 stored revisions across two organizations.
Reopening preserved all IDs and active versions. See evidence/hub-db-upgrade-build-01.log
and evidence/hub-postgres-upgrade-02.log. The temporary engine was stopped.

At e90eef5, a clean graphical install, app and relay typechecks, 34 targeted
unit tests, three Chrome checks and Playwright test discovery passed in
the worker. At 2083201, the active desktop build and native/Wasm contract
passed. Electron 44.12.2 and Playwright 1.66.0 launched the exported UI on
Linux in Xvfb, checked the window preferences and exercised the native
projection bridge before and after reload. The archive's SUID helper was
not configured. This test ran with Electron's own OS sandbox disabled
inside the isolated offline workstation sandbox. It does not qualify a
sandboxed production installation. See evidence/desktop-build-main-01.log
and evidence/desktop-electron-smoke-04.log. The inherited wrapper still
references the old Node server; Pilsner packages the separate active shell.

At 1aa8d6b, 396 Rust tests passed, seven opt-in tests were skipped, and
eight CLI, MCP and graphical journeys passed. Setup required both trust
grants, refused archival during execution, emitted two ordered state
changes and ran once under repeat delivery. The restart fixture interrupted
a real checkout script after its first write and confirmed a failed state
without repeat execution. See evidence/setup-admission-checks-02.log and
evidence/workspace-setup-recovery-01.log. At e5a04ad the Hub validation
contract and 34 other tests passed along with Chrome. Five opt-in SQL
cases are separate. See evidence/hub-public-validation-01.log.

At 0ac81ff, notify 9 and vt100 0.18.1 passed 386 Rust tests, six journeys
and six managed-host tests (evidence/terminal-watcher-01.log and
evidence/managed-terminal-watcher-01.log). At bae53c3 the pinned status
request checks identity, configured probes and provider authorization;
a catalog denial leaves basic status usable. See evidence/status-wire-integrated-01.log.

The 710e79a direct Base64 and Ed25519 upgrades resolved across five
workspaces. Core passed 390 tests. A Z.ai empty-fixture regression in the
subsequent CLI run was fixed in ca86c47: missing usage data is distinct
from an empty subscription list. Nine usage tests and nine further journeys
passed. The private runs passed 26 Enterprise, six managed-host, two issuer
and two billing checks including the separately invoked lost-reply case.
See evidence/cargo-direct-{core,managed,enterprise,issuer,billing}-01.log
and evidence/cargo-direct-cli-02.log. These used local test keys and
synthetic responses. GitHub's production Cargo update job 49668116548
completed successfully at 7f9044c.

The integrated calendar and reload build at f5c03ee passed 383 Rust
tests and the Hub Chrome journey (seven separate opt-in tests skipped).
Monthly and yearly schedules use real calendar dates, including last-day
and ordinal weekday selection, leap years and skipped missing dates.
See evidence/calendar-months-integrated-01.log. The graphical dependency
cleanup removed the unused standalone React Navigation dependency. The
worker's clean install, app typecheck, 250 navigation checks and four Chrome
tests passed. Expo Router retains another path to decode-uri-component.

At 6492406, the daemon reports applied settings, launch-controlled edits
and restart requirements. Eight integrated journeys passed, including the
legacy CLI, pinned schema, failure privacy and mode validation. Both wire
paths enforce the same policy. See evidence/reload-report-live-02.log and
evidence/reload-wire-errors-01.log. CLI restart now checks saved provider,
tunnel, relay and web settings before stopping a healthy daemon. The first
ten foreground/background, SSH, crash, backup, service and tunnel checks
passed at 0f37a00. An existing restored-home diagnostic regressed; 4df4dc8
restored it. Full-home recovery and five accompanying checks then passed.
See evidence/daemon-lifecycle-combined-01.log and
evidence/daemon-lifecycle-preflight-01.log. Remote shutdown acknowledges
the request only. Force, terminal cleanup flags, remote restart and native
platform qualification are outstanding.

All ten jobs passed in GitHub run 49654058326 at 0575683. At ecf8662
GitHub cleared the six SemVer alerts (40 open: 22 high, 17 medium, one
low). The installed app, protocol manifests and workspace lock matched
the remote blobs. PRs #32, #34, #48 and #49 were closed as superseded.
The editor subset of #47 passed 185 highlighter tests and a Chromium
TypeScript and Vim edit. All eight consumers resolved the same editor
state package. The separate app Diff 9 update passed 224 tests and app
typecheck. EAS still requires Diff 7; this is tracked separately from #50.

The independent Community export at ecf8662 passed 380 Rust tests and
52 offline journeys with 6,577 before/after source checksums. All five
PostgreSQL Hub cases passed in disposable databases. See
evidence/community-21-ecf8662.log and evidence/hub-postgres-ecf8662-01.log.
The earlier export at 259f20f hit the CLI fixture's 20-second process
timeout twice. At 0d74000 only startup and restart get extra time for
the CLI's own 30-second readiness window. All 12 affected journeys
passed across evidence/daemon-lifecycle-deadlines-01.log and
evidence/daemon-lifecycle-deadlines-02.log.

The core and Community runner jobs in 49666029066 failed because the
status test relied on umask 077 when creating the parent of its runtime
directory. The fix sets the home to 0700 explicitly. The Cargo updater
also tried to resolve an unpublished GPUI path dependency as a standalone
crate. The five independent production roots and five CLI fixtures under
umask 022 passed locally (evidence/runner-umask-01.log). Unix configuration
editing, live reload, privacy, lock and scope checks passed in
evidence/daemon-config-combined-01.log.

At f4ca4db, daemon status observes local readiness and endpoint health
without creating the home. The loopback, stale record, rejected credential,
PID mismatch, raw status, full host and SSH fixture checks passed, along
with formatting, CLI Clippy and the workspace build. See
evidence/daemon-status-combined-01.log. The status view does not claim the
upstream desktop supervisor, Tailscale or service catalog metadata. The
preceding integrated Rust suite passed 380 tests with seven opt-in tests
skipped; the two migration fixtures ran separately. See
evidence/hub-and-ssh-resume-01.log.

The graphical workspace now resolves Markdown-it 15.0.3 and uses the bundled
types. The removed server's orphaned Markdown 10 entry was pruned. At 57d2892,
573 focused unit tests and 44 Chrome tests passed. Both versions exposed the
same two failing browser suite imports and ten translation type errors.
At ce74a94 and 654a45e, the missing SVG fixture export and translation
types were repaired. App typecheck, 89 unit tests and 93 Chrome tests
passed, including all 83 tests from the two affected suites.

At 2177718, Mermaid 12.4.1 replaces the patched 11.x runtime. An isolated
2,414-package install, stable lock regeneration, app typecheck, reproducible
renderer generation, 16 unit tests and 13 Chromium tests passed. The browser
blocked an external image in the isolated diagram frame. The renderer handles
packet diagrams even without Object.groupBy. At a2ec4c7 the actual size gate
accepted the 83-file production web export and rejected a nested file at the
24 MiB boundary. The web CI script now runs app typecheck and the size gate.
See [performance](performance.md) for payload measurements. Android and iOS
package sizes and runtime impact remain unverified.

At fed30ae the SDK 57 config plugin update removed its legacy Xcode 3/UUID
path. The Expo configuration and native project parse/write checks passed;
older EAS and config plugins still consume older UUID versions. Dependabot
PR #47 mixes runtime, test and editor versions. At bd324ce the first-match
groups route these independently, with major changes and security updates
outside the weekly groups. Eight package examples and seven CI routing
tests passed. Regrouping is not proof of an updated lockfile.

The Rust CLI at 73e7e1e passed strict Clippy, 374 workspace tests and eight
CLI journeys. The two extra migration runs published a current-schema target
with 120,000 timeline rows and 2,000 held messages, and recovered after
forced termination before commit, before publication and after publication.
See evidence/send-combined-01.log and evidence/send-outcomes-migration-01.log.
Send, wait and workspace archive also passed the scoped and legacy result
checks in evidence/agent-send-journey-01.log. Typed send records delivery
separately from agent status; the hold, withdrawal, stopped turn and replay
checks exercise both immediate and waiting clients. The raw JSON path
retains its prior digest and behavior.

At 972bd29, local MCP creation authorizes the launch agent before assigning
parentage. The direct graphical contract checked actual child creation,
failed prefix detach, exact-ID detach, refreshed labels and harmless replay.
Managed hosts require agent_detach in addition to child read access. Six
managed-host tests passed, including default refusal and exact policy expiry.
See evidence/parent-wire-contract-01.log and evidence/managed-detach-01.log.
The SSH extension at f50c484 requires support from both host and bridge.
The fixture substitutes the local stdio bridge for a live OpenSSH transport.

Hub at c58d40e supports up to 24 exact local times and multiple weekdays.
Rust checked all 72 occurrences over three selected dates. Chrome exercised
preview, draft insertion, saving, cross-page details and eviction from the
32-entry history. Only approved filters travel in URLs. The first integrated
browser attempt exceeded the five-second process readiness deadline under
disk contention. Startup now reports early exits separately and permits 30
seconds. A later first click exceeded five seconds; the unchanged browser
journey then passed with its original click limit. See evidence/parents-hub-01.log,
evidence/hub-and-ssh-01.log and evidence/hub-and-ssh-resume-01.log.

GitHub [run 49654058338](https://github.com/Pilsner-AI/Pilsner-Private/actions/runs/49654058338)
at 0575683 passed both dependency resolution and submission for all five
production Rust workspaces. The optimized Enterprise fleet fixture at the
same revision passed enrollment, policy enforcement, exact offline expiry,
restart and machine replacement with 1,000 simulated clients. See
[fleet qualification](fleet-qualification.md) for timings and limitations.

At c88c237, a child process importing four years of synthetic data (120,000
rows, five providers and 2,000 held prompts) was killed before commit, before
publication and after publication. Source digests remained unchanged and each
retry produced the expected bytes despite abandoned staging artifacts.
At 5b4fe3a, the negotiated agent log projection preserves every batched
Claude result within a single sequence. History, filtered tails and follow
preserve order, keep private fields out and avoid duplicates on reconnect.
The combined checks passed 104 test invocations and three journeys.
See evidence/batch-and-recovery-01.log.

At 2b73e4b, each frozen benchmark lock changed one SemVer resolution to
7.8.6. Both 312-package installs and one isolated startup, reconnect and
terminal comparison across all three binaries passed. This is a smoke
test of `patched-transport-3`, separate from historical performance results.
See evidence/semver-bench-locks-02.log, evidence/semver-bench-stage-01.log
and evidence/patched-transport-3-smoke-01.json. At 8e51e5b, the graphical
install checked 2,454 packages, 15 patches, 22 physical SemVer copies and
74 consumer edges. All 1,210 protocol tests, source maps, Expo configuration
and EAS CLI checks passed. Native packaging is a separate gate.

The repaired gaming PC completed all ten jobs in run 49642626017 at
896f59f, including managed-host, packaging, browser, billing and the
independent Community export. The final result is success. A separate
local verification at 8757883 passed 370 Rust tests, 27 manifests and
6,565 checksums. The first schedule update exceeded its ten-second
fixture deadline under disk contention. The same unmodified export passed
the remaining 12 journeys from that point, 48 total. See
evidence/community-19-8757883.log and evidence/community-19-schedule-resume-01.log.

The production workspaces use bundled SQLite 3.55.0 (rusqlite 0.44).
Community uses SHA-2 0.11 and Hub HMAC 0.13. Fixed digest vectors preserve
existing receipts and imported IDs. Strict Clippy, 373 Rust workspace tests,
the opt-in large import, six managed-host tests, five PostgreSQL cases,
backup, crash recovery, schedule, log, SSH, pinned PTY and Hub browser
journeys passed. See evidence/integrated-sqlite-hashes-01.log,
evidence/managed-sqlite-hashes-01.log and evidence/sqlite-044-postgres-01.log.
The graphical contract now has a per-request deadline and reports socket
closure, allowing fixture cleanup. Both terminal replay formats passed.

Dependency resolution at a84bc6f staged committed sources through Docker.
The five independent all-feature graphs contained 439 Community, 385
Enterprise, 452 managed-host, 197 billing and 197 issuer registry entries.
Every reference resolved in the corresponding graph. See
evidence/dependency-graphs-docker-01.log.

The integrated Rust and SSH changes through 346110d passed 370 workspace
tests and six managed-host tests. The five external PostgreSQL cases passed
separately with multi-select activity, authorized details and duration
pagination. The opt-in import fixture also ran separately: four years across
five synthetic providers, 120,000 active timeline items, 2,000 held prompts
and byte-stable reimport. The mixed whole-turn regression preserves original
Paseo metadata without overlapping the next native turn. See
evidence/combined-transport-01.log, evidence/managed-transports-01.log,
evidence/hub-c87d7e8-postgres-01.log and evidence/integrated-log-migration-01.log.

Graphical and CLI journeys cover filtered tool logs, permission
summaries, same-host recovery and aliases. The SSH fixture tests a legacy
peer and negotiated frames without network SSH. Ten multiplexed PTYs returned
300 exact replies across three payload sizes (debug, functional checks only).
See evidence/log-activity-ssh-01.log and evidence/ssh-terminal-02.json.
The graphical install passed 15 patches, 16 prebuild config tests and
26 diff tests in five suites. Transitive EAS still pins Diff 7.

The pinned checkout v7.0.1 revision matches the official tag and verified
commit. The three runner logs report 2.338.2. Both workflow files passed
YAML parsing and all seven checkout steps retain persist-credentials: false.
Seven path routing checks passed. Direct Rust consumers use tower-http 0.7.1
and tokio-tungstenite 0.30.0. Reqwest and Axum retain independent older lines.

Private manifests: only Enterprise management builds the OIDC and SAML providers.
Locked resolution removed 59 packages from the managed host and 117 each from
issuer and billing, with no new package versions. None of those three lockfiles
contains RSA. Management still resolves RSA 0.9 through openidconnect 4.1.
Strict Clippy and tests passed with the library defaults off (20) and with
SSO plus managed hooks (26), as did six managed-host tests, two issuer tests,
the loopback billing case and recovery from a lost issuer reply. Fleet load
is separate. See evidence/private-sso-library-02.log, private-sso-managed-01.log,
private-sso-private-issuer-01.log, private-sso-private-billing-01.log and
private-sso-fulfillment-01.log.

Rust SSH now forwards bounded agent and workspace pages, projected history,
usage and schedule messages. The disposable endpoint rejected an ambiguous
checkout, replayed create and dispatch across distinct processes, recorded
one provider prompt and reaped every child. The initial test shared a path
between two workspaces; the positive case now has a unique registered root.
Strict Clippy, 12 client tests, both schedule paths and the pinned host and
project contracts passed. See evidence/ssh-directory-02.log (Rust checks),
evidence/ssh-directory-03.log and evidence/ssh-wire-evidence-01.log.

Run 49625077062 passed billing and issuer after the runner repair. The
managed-host job reached Docker twice but its source bind mount lacked the
root manifests and notices. Rust and browser jobs now send the selected
Git archive to a temporary volume, which the checking containers mount
read-only. The Helm chart uses the Docker API too. All six source selections,
seven routing tests, three packaging checks, Helm lint and both renders
passed locally. The fixtures removed their volumes and the private engine
was stopped. See evidence/ci-source-volume-01.log and
evidence/ci-docker-source-gates-01.log.

At d1aeed2 the clean export passed 364 Rust tests with five PostgreSQL
tests separate and 27 internal manifests. Pairing timed out during daemon
startup after 45 journeys. The unchanged pairing and tunnel checks passed
on the same immutable export, with all 6,561 files verified again. See
evidence/community-18-d1aeed2.log and evidence/community-18-pairing-resume-01.log.

At f3b730d the Rust SDK preserved interleaved direct binary and JSON frames.
All 11 client tests and a ten-terminal release measurement passed. All 3,000
measured replies were complete. See [performance](performance.md).
At b2b3868, 33 draft tests passed with the Rust WASM engine, including
interrupted clears, malformed checkpoints, stale updates and future-version
refusal. See evidence/draft-recovery-b2b3868-01.log and [drafts](drafts.md).

Managed checkout preflight now streams published worktrees on startup and
staged restore. With 1,100 registrations, a conflicting final path prevented
publication. Correcting it permitted recovery and produced a bounded missing
path report. A separate full-home fixture verified stale location refusal,
two-way Git identity, missing checkouts, paired access, the original host
identity and queue holds. No source links were rewritten. Strict Clippy,
69 storage tests and three journeys passed. See
evidence/managed-recovery-scale-01.log.

Independent export b333d88 passed 363 Rust tests (five PostgreSQL checks
separate), 47 journeys, 27 internal manifests and 6,558 exact checksums.
See evidence/community-17-b333d88.log. At 017f2d1 the real local Wrangler
adapter passed 102 tests with the hosted test disabled. See
evidence/relay-ci-017f2d1-01.log.

Both attempts of run 49625077062 failed during private-job setup and
checkout on the Windows-backed runner volumes. Core, browser, Enterprise,
Community and package jobs passed. Local managed host, billing and issuer
checks passed, including the separately invoked offline fulfillment case
with a real fixture issuer binary. The billing CI job now exercises that
case for either side of the handoff. See evidence/billing-ci-standalone-01.log,
evidence/issuer-b333d88-01.log and evidence/billing-issuer-b333d88-01.log.

The independent 345be09 export passed 363 Rust tests (five PostgreSQL
checks run separately), 45 offline journeys, 27 internal manifests and
6,554 before/after source checksums. See evidence/community-16-345be09.log.

Agent update and log integration passed with the lifecycle, prompt and
rewind journeys. The update test now compares the entire out-of-scope
record before and after a denial; empty labels can be omitted on the wire.
Scope tests cover agent-only launch bindings and an incorrect host ID.
See evidence/agent-logs-update-01.log for strict Clippy and build results,
and evidence/agent-logs-update-02.log for all five journeys.

The Rust CLI built, passed strict Clippy and exercised creation in four
workspace, worktree and lifecycle journeys. Tests covered background
inheritance, explicit visibility, a named path, project-only local branch
selection, an existing branch, a synthetic GitHub pull request and a
replayed key. See evidence/workspace-create-01.log and
evidence/workspace-branch-02.log.

GitHub job 152843927410 at c8ad964 failed during actions/checkout with
I/O errors reading loose Git objects and writing the shallow lock. The
application check never started. The guarded local managed-host checks
at 8833426 passed formatting, strict Clippy and all six tests. See
evidence/managed-host-8833426-01.log.

At 00a72ad plus workspace listing, the CLI and host enforced launch scopes
on stop and archive. Forced archive sent one interrupt and held pending work
through restore. Workspace listing paged 402 visible records without exposing
metadata; hidden, archived and inherited scope were tested separately. Strict
Clippy, three policy tests and six journeys passed. See
evidence/workspace-lifecycle-01.log and evidence/workspace-list-01.log.

Independent export af83c4f passed 363 Rust tests (five PostgreSQL cases
separate), 43 offline journeys and all 6,548 source checksums. See
evidence/community-15-af83c4f.log.

The first PostgreSQL status-sort check after 921cd91 returned an internal
error: the first comparison inferred a 32-bit rank for the 64-bit cursor.
Casting the rank expression at its source fixed both initial and continuation
requests. All five PostgreSQL checks, 21 SQLite and other Rust Hub checks
and Chrome passed. See evidence/hub-activity-sort-02.log.

At af83c4f a fresh graphical installation from the export added 2,449
packages with the same lock digest. All 80 localization, 155 desktop update
and 1,210 protocol tests passed. The browser build produced an Expo export
with the Rust WebAssembly engine. See evidence/web-af83c4f-prepare-01.log
and evidence/web-af83c4f-qualified-01.log.

At af83c4f, the integrated Rust build, formatting, strict Clippy, four CLI
and MCP journeys and 23 Hub tests passed. The Codex fixture exercised
scoped public questions, private stdin input, legacy peer refusal, denied
and protected requests, and interruption. Hub search and paging passed in
Chrome and all five PostgreSQL cases passed with cleanup. See
evidence/worktree-permit-activity-03.log and evidence/hub-activity-pg-02.log.
External vendor and database service deployments remain unqualified.

An independent export at cbba4a0 passed 361 Rust tests (five external
PostgreSQL cases separate), all 42 offline journeys, 27 internal workspace
manifests and 6,544 checksums before and after execution. No private
workspace or Git history was present. See evidence/community-14-cbba4a0.log.

The Rust worktree CLI exercised remote-first branch creation, an existing
local branch and a detached pull request from a disposable bare repository.
Listing excluded an unmanaged checkout and tracked an external branch change.
Archive retained uncommitted files and recovered the original receipt after
restart. MCP workspace actions and the project CLI passed in the same build.
See evidence/worktree-cli-build-01.log and evidence/worktree-cli-recovery-01.log.

The five isolated PostgreSQL 16.16 checks passed after dd44799. A worker
reported synthetic private output twice with the same lease. Two claimers
produced one reply delivery. The full activity view retained that output;
the filtered summary on the other connection reported one attempt and sent
status without a details field. See evidence/hub-reply-pg-01.log.

At dd44799, agent inspection resolved prefixes within the active workspace.
Formatted output omitted native permission details, while plain --json
retained the original script interface. Inspection, mode, list and OpenCode
journeys passed. The Hub activity summary showed reply attempts without
fetching worker details. Chrome and 21 Hub tests passed; external PostgreSQL
checks run separately. See evidence/inspect-replies-01.log.

At c8ad964, GitHub reported 62 open alerts, including no critical alerts
and none in the benchmark fixtures. The intake had 369 alerts, five critical.
The following local changes (6a58e8e and 1c519ac) passed clean installation,
offline lock verification, 155 desktop updater tests and a real EAS archive
round trip. The updater tests used the existing Electron 44.12.2 distribution
because install scripts were disabled. See evidence/desktop-deps-01.log,
evidence/desktop-updater-02.log and evidence/desktop-deps-smoke-01.log.

Run 49607960644 was superseded while waiting for billing. Its final job
remained queued after cancellation. The result job now skips cancelled
runs but still evaluates component failures and intentional path skips.

At bc66dec the agent and project listings passed together with the
original host and annotation journeys. The Hub subset passed 20 tests,
with two PostgreSQL cases separate. Google Chrome exercised authorization,
three upcoming occurrences, explicit insertion, preservation of comments,
save/reload and refusal to overwrite an existing schedule. See
evidence/list-project-hub-01.log.

At bb7b8dc the CLI, pinned WebSocket contract and MCP tests confirmed
directory selection, project grouping and creation receipts. A key
conflict rolled back the inferred parent registration. Initializing Git
preserved both the original workspace receipt and the project display
name. See evidence/cli-project-binding-01.log.

At 133ebf4 the complete workspace run passed 357 Rust tests with five
PostgreSQL cases separate. The nine import cases took 742.30 seconds
under disk contention, versus 7.20 seconds in the earlier isolated run.
These durations describe the test environment, not application latency.

At 133ebf4, all eight integrated CLI and MCP journeys passed. Workspace
selection now limits terminal IDs, name lookup, listings and agent mode
prefix resolution. The Linux PTY check covers ambiguous names across
shared roots, line ranges and legacy raw commands. A separate password
session check exercised access control on workspace-bound terminals. See
evidence/integrated-scopes-01.log and evidence/mode-terminal-policy-01.log.
The CLI account usage, agent mode, terminal and OpenCode journeys are
included in both the Rust job and the standalone Community allowlist.
The latter now selects 39 journeys.

An immediate provider exit following a permission cancellation initially
caused an unconfirmed MCP result. At 8593dc6 a closed provider counts as
finished only after the original callback was accepted and the queue
hold succeeded. The policy test, two CLI tests and all three relevant
journeys passed, including stale IDs, stop denial, both exit paths and
restart with pending work. See evidence/permit-interrupt-02.log.

At 7cf922e, formatting, strict Clippy, the workspace build, 356 Rust
tests and the MCP provider journey passed (five PostgreSQL tests separate).
See evidence/provider-usage-import-01.log. At 52c612e all 12 migration
tests passed, including recovery of the prepared label journal. The two
pinned clients use internal draft/layout stores without a supported export.
See evidence/opencode-variant-host-01.log.

At 1a11fd2 the graphical and GPUI npm locks passed offline dry runs.
Babel 7.29.19 passed the Expo and React Native TSX source map checks.
Ajv 8.20.0 handled schema references and URI tests. EAS 28.4.0 performed
host discovery and exchanged a catalog request with a loopback WebSocket
fixture on ws 8.23.2. These are targeted dependency checks.

Rust changes integrated at 7cf922e passed 41 catalog/provider, six usage
and 11 migration tests in their individual worktrees. The synthetic MCP
journey matched model-specific reports without probing for vendor defaults.
OpenCode uses bounded verbose inventory with a plain-list fallback. An
explicit variant is validated against the selected model before launch or
resume. Live accounts have not been exercised.

The importer was interrupted in child processes before commit, before
publication and after publication. Retry and reuse passed. The mixed
fixture contained 31,999 active history rows and 2,053 source queue rows:
2,052 held entries and one orphan retained in metadata. The source stayed
byte-identical. This does not simulate a machine losing power.

At 3a91aba npm updated a single lock entry to follow-redirects 1.16.3.
The Axios redirect fixture passed on loopback, as did lock regeneration
and the offline npm ci dry run. The benchmark track at f43a193 preserves
the frozen published packages, including 0.20.1. See performance.md for
the successful patched-transport-2 smoke and original graphs.

At 382fda4 the combined client lock passed an offline npm ci dry run and
byte-identical regeneration (SHA-256
`e1b9e622ac2700788b79bd6d073b556187acea4f4b20d5f016057fa5d3a6acd6`).
Expo config-plugins 9.1.7, plist 0.3.3 and XML 0.8.15 passed synthetic
configuration and serialization checks. The follow-redirects 1.16.2 and
tmp 0.2.7 fixtures exercised a local HTTP redirect and file cleanup.
Wrangler 4.172.1 and stable Miniflare 5 installed with all 15 patches
applied. The isolated relay took 168 seconds to start under load, served
health checks and transferred data in both directions over v1 and v2.
The offline process used Wrangler's placeholder for Cloudflare request
metadata. See evidence/wrangler-relay-stable-02.log.

Microsoft Graph confirmed Email on the verified nondefault domain.
Exchange trace showed exactly one delivery per externally sent test,
including the scoped redirect for an unregistered address. See business-mail.md.
On Meshify all 20 guarded storage checks passed. An accidental unguarded npm
usage error during worker diagnostics wrote a 4,191-byte log to the real
profile. It was matched to this invocation, transferred to the SSD cache,
compared byte for byte, and removed from the boot volume. Commands now use
literal arguments so shell substitution cannot run outside the launcher.

At 1d91456 GitHub reported 183 open alerts, including two critical issues
in the benchmark dependency graphs. The new benchmark track retains the
original sources and historical comparison. Both fresh script-free
installs resolved the SDK's cross-spawn to 7.1.2. See performance.md for
the separate smoke results and the earlier interrupted run.

All jobs in Actions run 49596791437 passed for 0abb35f. This is the
baseline before the subsequent dependency batch.

The combined install applied the local patches and left its input lock
unchanged. A stalled optional node-gyp build was stopped after verifying
the Linux tracing stub with local headers; npm used its supported fallback.
A clean resolution and a separate incremental install of the final math
dependency retained one KaTeX 0.18.2 package. The app, native Markdown and
embedded Mermaid resolved it. The prior runtime failed the new stale-file
check as expected. Regeneration, both consistency checks and a real Chrome
fixture passed, including a diagram after a render error. The math worker
passed 290 tests plus focused browser checks for actual font loading and
MathML. Its broader browser harness timed out during startup. See
evidence/client-security-integrated-04.log, evidence/client-katex-final-03.log
and evidence/client-final-renderer-01.log.

At ffbdbc5 the complete Rust workspace passed 349 tests with five
PostgreSQL cases separate. All six managed-host tests passed with the
installation operations classified. Formatting and strict Clippy passed
in both workspaces. See evidence/provider-installation-checks-01.log
and evidence/managed-installation-02.log.

The direct UI update 8289140 passed a clean npm install, all 26 workflow
tests and 16 Mermaid tests. Two runs of the Mermaid generator were
byte-identical after rebasing its local lexer patch. The offline production
web build compiled the Rust engine for WebAssembly, then exported 26
bundles and 45 assets. Separately, 448 tests across 11 suites passed with
Markdown-it 14.3.3, including streaming, image and file links. These
checks precede the subsequent combined transitive dependency update.

GitHub job 152729457864 at 0abb35f independently exported 6,525 files and
27 manifests, then verified the same checksums after 35 offline journeys.
The private enterprise job 152729457927 passed at the same revision.
The updated preview also passed Wrangler's offline dry run with no service
bindings. All fourteen archived files matched the standalone preview.
See evidence/site-contact-wrangler-03.log.

The provider installation contract passed against the v0.21.3 client,
including owned observation, explicit release, a newly available executable
on a disabled profile, unknown profiles, and an unsupported update. Eight
wire rows record these fixtures. A targeted catalog test verifies profile
PATH handling and executable permissions. See evidence/provider-installation-01.log
and evidence/provider-installation-wire-01.log.

The site in cf4268d passed desktop and mobile service checks on all six
routes, plus four standalone pages at five viewport widths. Contact
navigation, billing preview states and the local sales fixture all passed.
The standalone artifact is release/pilsner-app-preview-03/public and
contains no submission forms. See evidence/site-contact-03.log.

GitHub recognized the local merge of PR #7. After pushing 0abb35f, the
open Dependabot total was 344 (4 critical). This supersedes the 369-alert
snapshot at intake, not a claim that all package updates passed. The
additional shell-quote advisory prompted 414b364. Its reviewed lockfile
has SHA-256 6d043e349d2ff6738b528578cfce998a8149f56603bee2164bcefec6e9a342c0.
No cloud build or publishing action was used.

Run 49588496736 on 771c1c2 was green including the browser archive check,
core, managed host and Community checks. Packages were skipped by routing.

Provider and permission integration passed 13 Rust tests, four offline journeys,
the pinned client contract, formatting, locked build and strict Clippy. Model
selection survived a failed refresh. The original check caught an ambiguous
freshness label when a recent successful result survived a later error.
The corrected host reports a stale retained catalog and does not probe from
diagnostics. Decisions used real callbacks from a synthetic provider,
including a batch, scoped callers, ambiguous prefixes and replay refusal.
See evidence/provider-permit-cli-02.log. No vendor account was used.

GitHub's Community export job 152706094619 on 771c1c2 verified the
exact file set and checksums for 6,515 files before and after the build.
It resolved 27 internal manifests and passed 31 offline journeys.
Managed-host job 152706094694 passed. These checks precede the heartbeat
and workspace script CLI additions.

The script CLI and MCP journeys verified a supervised loopback service,
shared-directory selection, an untrusted workspace refusal, isolated stop
and the selected workspace's identity in the service response. The pinned
v0.21.3 decoder accepted the host feature bit and script lifecycle frames.
The older-host fixture received no lookup or launch. Both compatibility
tests, formatting, locked build and strict workspace Clippy passed. See
evidence/script-cli-01.log. An exact-name follow-up confirmed that an extra
space cannot launch a different script, and verified the human-readable
URL and terminal ID. See evidence/script-cli-exact-02.log.

The CLI and MCP heartbeat journeys passed alongside the schedule CLI,
four daemon schedule tests, workspace formatting, locked build and strict
Clippy. The fixture checked caller and workspace mismatches, rejection of
a non-heartbeat, paused edits, preserving a timezone, replacing a timezone,
expiry, conflicting keys and replay after restart without sending a prompt.
The policy test rejected both a denied edit and denied prompt delivery
before allowing the same key. See evidence/heartbeat-cli-integration-01.log.
The pinned inventory now includes required CLI flags. The heartbeat command
and its five flags have fixture evidence. Remote sessions, actual vendor
accounts and exact human output comparisons remain separate checks.

Dependabot job 152695052728 fetched the Cargo updater on the organization
runner but Docker reported the image missing before the updater started.
GitHub declined the dynamic workflow rerun. This run did not evaluate
the updated manifests. The Docker, Rust toolchain, Actions and npm update
runs 49587406182, 49587405608, 49587405622 and 49587405381 succeeded.

The relative-expiry compatibility test used a disposable older host with
no feature bit. The CLI returned an explicit error before sending a
schedule request. The supported host completed the CLI journey and pinned
codec contract. The locked workspace build, formatting and strict Clippy
passed. See evidence/schedule-expiry-negotiation-01.log.

At 0f28ebf the complete Rust workspace passed 338 tests, with five
PostgreSQL cases separate. Formatting, strict Clippy and the CLI, graphical
and MCP schedule journeys passed together. The CLI checks exercised all
nine commands, conflicting inputs, hidden heartbeat targets, UTC and daily
cadences, relative expiry, clearing limits, run-now, active deletion and
replay after restart. The initial failed active-delete case now uses the
host's dispatch lock and rechecks resolved ownership. The earlier rustdoc
failure occurred while the shared interval helper was being moved; the
consistent build includes the dependency and passed documentation tests.
See evidence/schedule-cli-integrated-02.log. Managed host formatting,
strict Clippy and six tests passed at 39f51b1, before the CLI wiring, in
evidence/managed-schedule-39f51b1.log.

The v0.21.3 inbound and outbound codecs accepted directory suggestions
against the real daemon. Directory-only and file suffix searches returned
the expected lexical paths; an unregistered directory returned no entries.
The separate index journey verified two workspace IDs sharing one root,
live refresh and archive restoration. See evidence/directory-schema-01.log.

The remote package job 152660661813 on 6b787c7 passed health checks on
the Hub, host, relay, management and managed-host images. Files needed by
the container no longer rely on the runner and Docker sharing a temp path.

At 39f51b1 the pinned client contract and graphical schedule journey
verified creation, changing settings, refusing an invalid patch without
changing the schedule, adjusting and clearing limits, original run IDs,
separate Git worktrees, passing high effort to a synthetic provider and
replaying without a second turn. The MCP default archive choice matches
the pinned client. The first graphical creation and one subsequent MCP
heartbeat archive hit local timeouts under heavy disk load. Both passed
on rerun without changing any deadline. Both daemon policy regressions,
formatting and strict workspace Clippy passed. See evidence/graphical-schedule-02.log,
evidence/integrated-schedule-followup-03.log, evidence/worktree-archive-contract-01.log
and evidence/schedule-git-stack-02.log.

At 6b787c7 GitHub job 152660661766 validated the read-only Community source
volume on the remote Docker runner. The independent build verified 27
manifests and 6,509 files, ran 333 Rust tests successfully and passed 29
offline journeys. Five PostgreSQL tests use a separate fixture. This
preceded the additional graphical schedule journey.

The integrated worktree build at 8ea507c passed four daemon and six
storage checks and the MCP schedule, heartbeat and workspace action
journeys. A first Git schedule run exposed stack exhaustion in the nested
manual dispatch. Boxing the dispatch and checkout futures fixed it with the
same default stack. Two Git runs used distinct branches, retained their
directories after archive, left source changes alone and did not duplicate
work after restart. See evidence/worktree-scheduled-build-01.log and
evidence/schedule-git-stack-02.log. The `d18e440` automation change passed
19 package tests and strict Clippy in the worker.

At 6b787c7 the uploaded graph artifact 16898317612 from Actions run
49577497537 matched the pushed commit, main ref and Pilsner-AI detector.
All 439 package identities (48 direct) had a closed dependency graph.
Resolution job 152659460842 and submission job 152661034319 both passed on
the designated self-hosted runner. Only the latter had write permission.
The configured self-hosted Dependabot runner executed both Docker and Cargo
updates. Cargo could not fetch generated GPUI paths, so 0a3ab58 removed
that generated crate from standalone discovery. Its npm owner is retained.
The remaining configured roots passed evidence/dependabot-roots-01.log.

The remote browser job at 6b787c7 passed all 91 protocol test files but
expected an older history RPC for the archive menu. At 0c79756 the local
Chromium fixture verified the subscribed archive snapshot, clean-profile
lookup, restoration and continuation on the same native fixture thread.
See evidence/browser-archive-head-01.log.

The new organization owns Pilsner-AI/Pilsner-Private. On 2026-12-15 the
private development App read the expected b962bd0 on main, pushed 9846279
and verified that Git returned the same head. API checks showed the existing
runner online with local-docker, dependabot and dependency-submission labels,
Actions enabled, alerts enabled and automated fixes enabled and unpaused.
The installation covers the organization; local grants explicitly select
only Pilsner-Private. The earlier dependency run 49540861113 completed both
jobs; the updated detector produced 439 resolved packages locally.

On the old runner job 152628801712 Docker saw an empty source bind and
job 152628801667 lost its stopped Hub container. The revised export streams
source into a volume and the package smoke test stages its own files.
ShellCheck and three package regression tests passed. All nine provider
snapshot tests passed after moving the generated validator import out of
the five-second assertion budget (5.01 s import, 10 ms tests). See
evidence/github-move-graph-01.log and evidence/protocol-provider-collection-01.log.
Live runner qualification for these changes is tracked separately.

At 255b7a3 schema 17 and the scheduler passed three storage checks,
three upgrade and rollback tests, two daemon schedule checks and a
disposable-daemon test proving a denied archive cannot fire on a later
manual turn. All 14 automation tests passed in the isolated worker.
The MCP schedule and heartbeat journeys passed with unchanged deadlines
on rerun after an earlier schedule edit timed out. These cover separate
workspace IDs sharing a checkout, actual history IDs, retention, archive,
edits and restart. Formatting, strict workspace Clippy and the parity
ledger passed. See evidence/scheduled-storage-01.log,
evidence/schedule-authority-01.log, evidence/schedule-archive-journey-03.log
and evidence/schedule-archive-verify-03.log.

At fd4c312 the full offline workspace rerun passed 321 tests, with five
PostgreSQL cases separate. All six managed-host tests, both formatting
checks and strict Clippy passed. The isolated Community export at deda5a7
passed 317 Rust tests and all 29 offline journeys including live voice,
dictation, private Codex instructions, host presence and recovery. It
verified all 27 workspace manifests and all 6,502 checksums before and
after the run. The private engine had no containers or volumes remaining
and was stopped. See evidence/wire-mode-integrated-01.log,
evidence/managed-worktree-mode-01.log and evidence/export-ci-deda5a7.log.

The workspace run for the instruction changes recorded 316 passes, five
separate PostgreSQL cases and one Hub report timeout. At 218fdc1 the
connector retried a lost report under the same lease without resubmitting
the local work. A synthetic gateway withheld a committed acknowledgment.
The job finished in one attempt. The stale-lease test and strict Clippy
passed too. See evidence/hub-retry-01.log.

The integrated changes through 9cc16e3 passed five authorization checks
and the workspace, agent actions, activity and notification MCP journeys.
The temporary bare origin supplied GitHub and GitLab change refs. Both
checkouts preserved existing branches, skipped untrusted setup and did
not copy ignored local data. Replay after a ref moved returned the original
checkout. Denied fetch left no destination. A queued mode survived restart
and took effect at promotion; revocation preserved the original mode.
At fd4c312 the pinned WebSocket client exercised the same mode selection
and deduplication. See evidence/mode-and-change-01.log and
evidence/wire-mode-integrated-01.log. No live forge or provider was used.

The restored-home rerun at ed80cbf passed both process exits and endpoint
removals, private home restoration, paired viewer access, workspace trust,
uncommitted files, paused schedules and replay of held work. The recovery
fixture now waits for the actual foreground child to finish. Worktree
creation has a separate deadline from the WebSocket hello. No production
deadline changed. See evidence/restore-owned-daemon-02.log.

The integrated Codex creation journey at 5fffe8d passed owner-first
developer instruction composition, scoped creation, changed-key refusal,
privacy of ordinary responses and native thread resume after restart.
Action and local notification journeys passed too. See
evidence/system-prompts-combined-02.log. Live account qualification remains open.

The combined run through a161f1c passed strict Clippy, 16 dictation tests,
the two scoped policy regressions and all three pinned voice journeys.
An out-of-order prefix produced no partial before gap repair. Cancellation
reaped a held preview, and both an interrupted and a failed preview still
allowed an authoritative final. The companion and relay fixtures verified
local labels, a fresh grant on re-pair, filtered host discovery, expiry,
observer scope and revocation. Full-home restore assertions passed but
the cleanup poll timed out. See evidence/partial-and-hosts-01.log.

At a3930cd the restored and original SQLite databases both honored private
agent instruction receipts. Changed input conflicted, invalid requests left
no receipt and no agent or queue listing returned private instructions.
Three upgrade cases passed. See evidence/instruction-storage-01.log.

At f8bb4ed the Rust host passed formatting, strict Clippy, 13 voice
unit tests and the scoped live speech policy test. Synthetic PCM over two
sockets exercised speech onset, quiet and explicit endings, authorized
interruption, abort, agent switching, disable, disconnect and child cleanup.
A refused onset could not be finished after access returned; on reload the
same target picked up the new command. Revoking send during recognition
left no transcript or new prompt on either agent. The pinned v0.21.3
WebSocket codecs accepted all three journeys (conversation, playback and
composer dictation). See evidence/live-voice-bindings-03.log. This did not
test a microphone, native playback or a vendor speech model.

On 2026-12-15, the read-only Cloudflare check returned a single active,
unpaused full zone for pilsner.app. The local evidence contains just the
zone name, type, status, pause flag and verification time. See
evidence/pilsner-app-zone-01.json. No DNS or deployment changes were made.

The independent Community export of a9f28a2 passed 296 Rust tests and
all 28 offline journeys, including the SSH child cleanup regression.
The exported tree contained 27 manifest roots and all 6,493 file checksums
matched after the run. Five PostgreSQL tests remain separate. The dedicated
engine had no containers or volumes left and was stopped. See
evidence/export-ci-a9f28a2.log.

The integrated b52616b run passed 284 Rust tests, skipping five separate
PostgreSQL cases. All six managed-host tests and both strict Clippy checks
passed. Its independent export verified 6,488 files, 27 manifests, the
Rust suite and 24 journeys, then caught two SSH children left by rejected
commands. The shutdown fixture also timed out awaiting endpoint removal.

At d980fa3 the CLI awaited SSH shutdown on rejected requests, bad arguments
and failed negotiation, and retired replaced transports. The Linux fixture
adopts orphaned children so a host init service cannot hide this failure.
It now waits for its own foreground daemon to finish. All ten connection
and framing tests passed, along with SSH replay and cleanup, pairing and
tunnels. See evidence/ssh-reap-01.log and evidence/ssh-reap-regression-01.log.

At dac20fd, 12 Rust dictation and six managed-host tests passed. The
two-socket journey used a synthetic WAV reader. The pinned codec accepted
the start, acknowledgment, chunk, finish, finish acceptance, cancel, error and
final transcript frames and both capability states. Cancellation reaped
the held child. No raw audio or transcript was found in daemon output.
The output-only voice journey passed with the same host and protocol.
See evidence/dictation-integration-02.log, evidence/managed-dictation-01.log
and evidence/dictation-codec-01.log.

The combined build at c2191b6 passed six of seven MCP journeys on its first
run. One synthetic sender tried to steer around another agent's queued
prompt. The host preserved the queue; the fixture now uses the standalone
owner to release the existing turn. The corrected local notification
journey passed in 31.5 seconds. Other checks covered mode transitions and
reload, caller ownership, agent creation, session retirement, workspace
persistence, voice playback and paged forge activity. The forge test
verified that remote check names cannot enter prompts. See the original
evidence/combined-voice-notify-journeys-01.log and the corrected
evidence/mcp-notify-dispatch-02.log.

The two failing MCP journeys were rerun together against the rebuilt host.
Both passed at the original deadlines (16.4 s for scoped agent delivery,
retirement and resume, 7.5 s for active schedule edits and deletion).
The targeted suite passed 15 tests in the terminal worker and daemon.
See evidence/retest-close-schedule-02.log and evidence/registration-recovery-01.log.

At 535e11b all five terminal worker tests passed in 2.03 seconds with the
original readiness deadlines. Endpoint, local credential and PTY worker records
are ephemeral and privately published after a complete write. The new code
also removes a temporary endpoint file when publishing fails. Strict Clippy,
formatting and a workspace build passed. See evidence/registration-recovery-01.log.

At 1419605 Enterprise upgrade failure, corrected retry, retention pruning and
legacy audit cursor preservation passed with managed hooks enabled. Schema
creation and legacy migration commit together with synchronous FULL unchanged.
See evidence/enterprise-schema-transaction-01.log.

At fcc3e4f six Rust synthesis tests and a two-socket loopback journey
passed. The initial journey timed out waiting five seconds for a second
audio frame, shorter than the 15-second synthesis deadline. The corrected
fixture detects early tool termination and allows MCP/CLI startup plus
synthesis. The pinned v0.21.3 client codec decoded the actual five frame
types, including abort and a fresh connection after disconnection. Wrong
socket, replayed ID, oversized UTF-16 text, disable and no-listener behavior
passed. The CLI and synthesizer arguments and host log did not contain the
test utterance. No microphone or audio output device was used.
See evidence/voice-codec-02.log and evidence/voice-build-02.log.

At 4a711cd the integrated Rust host built successfully and strict Clippy
passed. The change-request journey took 120.9 seconds with a synthetic forge:
URL and caller checks, stale reads, comments and reviews, redaction, checks,
restart, duplicate suppression, close and unsubscribe. The watcher reads a
bounded page per source. A post-restart prompt in the actions journey hit
the ordinary ten-second MCP deadline; schedule fixture creation exceeded
30 seconds. Keep those results in evidence/integrated-watches-close-edits-01.log.
All six managed-host tests and strict Clippy passed with the cancellation and
watch policy mappings in evidence/managed-session-watches-01.log.

The next independent export at b1b8352 failed in the daemon heartbeat policy
test after 77.18 seconds with an unqualified deadline error. The local daemon
suite subsequently passed both heartbeat and schedule policies. The Docker
container and volume were removed and the private engine was stopped.
770f800 distinguishes fixture readiness, client requests and graceful shutdown;
production timeouts were not increased.


| Revision | Observation | Reproduction |
| --- | --- | --- |
| 7896518 | The d26df22 build and final fixture passed all four local journeys. 257 Community and six managed-host tests passed, including policy refusal after alias resolution and a stale settings edit racing a label change. Both strict Clippy checks passed. Five PostgreSQL tests require their own fixture. | tests/mcp_workspace_journey.py, tests/mcp_provider_journey.py, tests/mcp_scripts_journey.py, tests/service_journey.py |
| 582f321 | 255 Community tests passed. Five PostgreSQL tests require the separate isolated database fixture. All six managed-host tests, formatting and both strict Clippy checks passed. | cargo test --locked --workspace; cargo test --locked --manifest-path enterprise-host/Cargo.toml |
| 3e84b4b | Probe fallback, invalid reload, receipt replay, restart, resumed agent and PTY, MCP and schedule invocation in isolated Linux homes | tests/host_journey.py |
| ec95e1b | Production Expo bundle in Chromium: direct login, creation, streaming, mid-turn disconnect, canonical replay, follow-up; exactly two persisted user prompts | apps/workspace/scripts/smoke-host.mjs |
| c40307c | Client permission denial, one-use native approval, wrong agent and replay refused | apps/workspace/scripts/contract-host.mjs and tests/host_journey.py |
| 3f90d63 | Shared-root watcher, per-workspace conversations, file edits, archive and restore | tests/index_journey.py |
| de31269 | Held prompts remain held after restart and new work; path and text search through the CLI | crates/storage/tests/host.rs and tests/index_journey.py |
| 77eb9d3 | Signed policy, identity, enrollment, approval, hooks and audit checks; 15 tests with managed-hooks | enterprise/tests and enterprise/src |
| 993cc3b | Test Checkout, invoice reconciliation and offline fulfillment using loopback fixtures | commercial/billing/tests/payment.rs |
| 645ed81 | Repeat import, supported native handles, disabled schedules, raw queue metadata, rollback | crates/migration/tests/import.rs |
| 9572c4e | Rust sidebar and Command Center used in Chromium; WASM parity fixture | apps/workspace/packages/app/src/runtime/workspace-engine.test.ts |
| d6b7b8f | SSH framing and cleanup via a stand-in executable; revoking turn authority while a prompt waits leaves it held | tests/ssh_journey.py and crates/daemon/tests/dispatch_policy.rs |
| 47f6092 | Review and adopt disabled schedules, safe refusal, no automatic dispatch, and tombstones | crates/automation/tests/imports.rs |
| c0998b0 | Sparse sidebar update and clean TypeScript fixture repair; 77 Rust workspace tests passed, one external PostgreSQL test ignored | cargo test --locked --workspace |
| 039c4cf | Boot disk read-only for workstation builds, Meshify private engine and profile isolation | docs/workstation.md |
| ac2bf68 | Mobile ABI and JNI, opt-in workspace tunnels, durable Hub completion replies | crates/client-mobile, tests/tunnel_journey.py and crates/hub |
| dd8e3a2 | Two physical connections, queue deltas, stop/hold, restart, cursor loss, promotion, rejected and uncertain steer | apps/workspace/scripts/test-support/queue-contract.mjs, crates/storage/tests/host.rs and crates/runtime/tests/lifecycle.rs |
| 713f0d3 | Rust live page and retirement planning, real WASM and fallback tests | docs/client-engine.md |
| 50a3816 | Nested calendar rules, DST and exactly one stored catch-up receipt after concurrent admission/restart on SQLite and isolated PostgreSQL 16.16 | crates/hub/tests/scheduling.rs |
| 77013e3 | Graphical Git creation, retry, file access, commit, checkout and setup state with a disposable repository | apps/workspace/scripts/contract-host.mjs |
| c6e499f | Rust chat Find index; 168 app tests passed with one skip, including fallback, plus seven engine tests | docs/client-engine.md |
| 144a889 | 106 Community tests passed and four external PostgreSQL tests passed separately. Five managed-host tests passed. Unmatched-event review and replay were exercised in Chromium with synthetic events. | scripts/ci/hub_postgres.py and crates/hub/tests/events-browser.mjs |
| 9328de7 | Read-only workspace configuration inventory, Pilsner precedence and trusted setup, with 17 workspace and bridge tests | docs/workspace-config.md |
| 2ac98c7 | Eight PTY, worker and bridge tests, including reconnect, script tracking, exit code, replay and old worker compatibility | crates/terminal/tests/scripts.rs |
| 395301c | Production Chromium: queue twice, withdraw, edit, pause visibly on stop, edit from CLI while disconnected, reconnect and send one held draft | apps/workspace/scripts/smoke-queue.mjs |
| 7289fda | 16 Enterprise tests with managed hooks, including authenticated per-machine policy reconciliation, interrupted connectivity and lease expiration | enterprise/tests/http_lifecycle.rs |
| 862557e | Clean Community export: 6,291 checksums and 27 local package manifests, offline build, 112 tests and five CLI/worker journeys; four PostgreSQL cases require their own fixture | scripts/community.py and docs/release.md |
| 014bba4 | Graphical branch search, validation, occupied-branch refusal, local switch and refreshed branch in the workspace descriptor | apps/workspace/scripts/contract-host.mjs |
| 4ee25d9 | Lost reply between separate billing and issuer processes, redelivery and verified offline Enterprise install | commercial/billing/tests/fulfillment.rs |
| 57289c4 | Partial draft checkpoint recovery and stale-write rejection, including WASM and fallback | docs/drafts.md |
| b91ebf8 | Graphical schedule creation, retry, update, run limits and durable invocation logs with a single dispatched prompt | apps/workspace/scripts/contract-host.mjs |
| 46b9436 | Production Chromium restored the selected prompt, replayed a fresh profile and continued on a verified synthetic fork. The CLI recovered an unacknowledged fork after restart without repeating it. | apps/workspace/scripts/smoke-rewind.mjs and tests/rewind_journey.py |
| 2ac0945 | Nine Rust tests, 29 app tests and a 20,000-prompt outline lookup comparison using WASM. | docs/client-engine.md |
| cee5984 | 18 Enterprise tests with managed hooks, including retry on outage and cancellation during fleet refresh. | docs/fleet-refresh.md |
| cb3216a | The pinned WebSocket decoder accepted live Codex context snapshots, replacement with missing counters, turn completion and persistent agent views. Rewind recovered the prior sample. | apps/workspace/scripts/contract-host.mjs and crates/storage/tests/host.rs |
| 41bd18c | Pi, Oh My Pi and OpenCode native usage from synthetic RPC and CLI streams; 14 provider tests | crates/providers/tests/streams.rs and docs/provider-usage.md |
| 70bf254 | Same-batch live reconciliation: 10 engine tests, 294 app tests with two skips, release WASM and type checking | docs/client-engine.md |
| feb8c17 | 19 Enterprise tests with managed hooks including two audit sinks, backlog exhaustion, restart and recovery. The clean Community export matched 6,315 checksums after 126 tests and six CLI journeys. Production Chromium passed host, queue and rewind journeys against the exported binary. Four PostgreSQL cases need their separate fixture. | docs/audit-recovery.md, scripts/community.py and apps/workspace/scripts |
| 690d50d | Live snapshot, no-overwrite restore with replayable creation receipt, committed WAL contents, interrupted migration rollback and refusal of orphaned sidecars or truncated data. Eleven storage tests and strict Community and managed-host Clippy checks passed. | tests/backup_journey.py and crates/storage/tests/upgrades.rs |
| bdbd0cc | 100,000 timeline records, 500 canonical pages, 99,916 retained tokens, four retirement markers, live ordering and stale-epoch recovery. Client reducer p95 fell from 58.78 to 15.74 ms on the fixture. | docs/timeline-scale.md |
| 33a2202 | 1,000 distinct signed enrollments, local policy caches, expiry, over-capacity denial and replacement. 417.31 s in one unoptimized loopback run. | docs/fleet-qualification.md |
| 098daee | Chromium discovered a synthetic ACP profile from an empty cache, applied model/mode/thinking, signed in afresh, and resumed with the three selected values. Pinned codec also verified bundle errors and clear behavior. | apps/workspace/scripts/smoke-agent-config.mjs and apps/workspace/scripts/contract-host.mjs |
| 4148ab5 | 133 Community tests, five managed-host tests, 20 Enterprise tests after adjusting the recovery fixture's timeout to include the HTTP budget and retry. Rebuilt production Chromium passed host, rewind and ACP journeys. The repeated 1,000-machine run passed; only the isolated verification read probe demonstrated a consistent improvement. | docs/fleet-qualification.md and enterprise/tests/http_lifecycle.rs |
| 660a5c3 | Read-only policy simulation through the CLI and scoped HTTP API. 22 Enterprise tests and five managed-host tests passed. | docs/policy-simulation.md |
| Agent archive | Chromium archived via /exit, located the read-only transcript from a fresh profile, and resumed the same native session. Storage pagination survived removal of the previous page boundary. | apps/workspace/scripts/smoke-agent-archive.mjs and crates/storage/tests/host.rs |
| Catalog negotiation | Full and compact sockets, both cache validators, home scope and subscription-scoped reference updates were decoded by the pinned protocol client. | apps/workspace/scripts/test-support/queue-contract.mjs and crates/catalog/tests/compact.rs |
| 5f58315 | 24 Enterprise tests passed, including admin-only draft preview, installed restrictions and no approval consumption. | docs/policy-simulation.md |
| 883e814 | A live synthetic loopback service retained its PID, port and terminal after daemon restart. Closing and reopening the listener changed health without changing lifecycle. Natural exit reported code 7. A separate subscriber received script start and exit. | tests/service_journey.py and apps/workspace/scripts/test-support/scripts-contract.mjs |
| 883e814 | Independent Community export: 27 local Cargo manifests, 137 passing Rust tests offline, eight CLI journeys and 6,338 matching post-test checksums. Four external Hub tests passed separately on disposable PostgreSQL 16.16. The container was removed and the private engine stopped. | scripts/community.py and scripts/ci/hub_postgres.py |
| Workstation isolation | The development check verified 20 paths or environment bindings on the separate volume, a read-only boot filesystem and a masked system Docker socket. A mismatched slot and a misplaced temporary directory were rejected. The packaging check also confirmed the private Docker data root. | docs/workstation.md and scripts/ci/check_storage.py |
| 3c63e3f | Simulated Pilsner and both pinned Paseo handshakes, typed rejection and redaction, 17 MiB direct frame, plus SSH regression | crates/client/tests/connection.rs and tests/ssh_journey.py |
| 09b2b8f | Killed the isolated foreground daemon during a provider turn and during an unacknowledged fork. Partial output survived, queued work stayed held, and no external effect was automatically repeated. | tests/crash_journey.py |
| Direct connections | Pinned codec verified legacy close-only clients, both rejection capabilities, duplicate hellos, unsupported versions and a 17 MiB single frame to the host. 140 Community tests passed; four external PostgreSQL cases are separate. Chromium reconnect and managed-host checks passed. | apps/workspace/scripts/test-support/hello-contract.mjs |
| Owner diagnostics | Read-only SQLite snapshot, queue pressure, held work, uncertain rewind and permission counters. Verified absent, unreadable, attached and restarted workers, including a service exit. The pinned client decoded the text report without host paths or credentials. | tests/host_journey.py, tests/crash_journey.py, tests/service_journey.py and apps/workspace/scripts/contract-host.mjs |
| f2960ae | Cold home and Git archive restored on fresh storage at the original paths. Paired viewer scope, uncommitted files, worktree trust, paused automation, history and held prompts survived. The previous local credential was refused. | tests/home_recovery_journey.py and docs/recovery.md |
| 6e5ea4b | Failed and interrupted audit attempts survived restart, deferred retries made no request, and full acknowledgments advanced ordered delivery. 25 managed-hooks Enterprise and five managed-host tests passed. | docs/audit-delivery.md |
| d2585df | The Rust SDK inspected unmodified v0.20.1 and v0.21.3 source workers on loopback. Both rejected a wrong password, returned provider snapshots and reported a dirty checkout with the expected branch. | docs/frozen-host.md |
| Workspace archives | Independent subscribers received inserts and removals, exact cursors resumed and older pages stayed reachable. Chromium found a hidden workspace by conversation title, restored the tab without reconnecting, then continued the same synthetic thread in a new profile after restart. Missing directories remained archived. | crates/storage/tests/archive.rs, apps/workspace/scripts/test-support/archive-contract.mjs and apps/workspace/scripts/smoke-workspace-archive.mjs |
| Hub and Community | 150 Community Rust tests passed. Five external cases passed separately on isolated PostgreSQL 16.16, including signed GitHub association filters, restart, receipt replay and rejection of untrusted association claims. Fixture container removed and private engine stopped. | crates/hub/tests/github_filters.rs and scripts/ci/hub_postgres.py |
| Discovery | A clean export exposed an intermittent Linux ExecutableFileBusy launch failure. A delayed-writer test proved the provider launches once; 35 consecutive runs of the six catalog tests passed after the bounded retry. | crates/catalog/tests/catalog.rs |
| b5ff8be | Independent Community export: 27 local Cargo manifests, 156 offline tests, ten CLI journeys and 6,364 matching source checksums. Rewind rejection preserves the actual hold reason. Five external PostgreSQL cases are separate. | scripts/community.py and tests/rewind_journey.py |
| Directory subscriptions | The pinned client paged past removed workspace and agent boundaries. Same-directory workspaces, background views and released subscriptions stayed separate. Permission arrival and resolution updated both attention membership and workspace status. 156 integrated Rust tests passed and Chromium reconnected without duplicate messages. | apps/workspace/scripts/test-support/directory-contract.mjs and apps/workspace/scripts/contract-host.mjs |
| Provider commands and controls | 165 Community tests passed. Native discovery fixtures covered Codex, ACP, Pi and Oh My Pi commands. Pinned codec and Chromium verified Codex Plan and Fast on the original synthetic thread across restart, CLI updates, clearing, rejection of unsupported fields, and creation replay without a new probe. | docs/provider-commands.md, apps/workspace/scripts/contract-provider-options.mjs and apps/workspace/scripts/smoke-codex-options.mjs |
| Rich prompt dispatch | 180 Community tests, five managed-host tests, strict Clippy, the pinned codec, and production Chromium passed. Verified paste/drop, native image bytes and temporary-file cleanup, attachment-only prompts, held queue edits and promotion across restart, invalid submissions, and no image on a plain follow-up. Five external PostgreSQL tests run separately. | apps/workspace/scripts/contract-attachments.mjs, apps/workspace/scripts/smoke-attachments.mjs and crates/storage/tests/host.rs |
| Forge launch | An independent b8fca83 build caught a Linux busy-executable failure in the GitLab fixture. Bounded retries now precede successful execution only. All ten forge tests passed, with five additional focused runs. | crates/forge/src/command.rs and crates/forge/tests/forges.rs |
| Private image uploads | Verified binary upload from Chromium, rejection of malformed transfers, socket isolation, correlated ping/pong between chunks, retrieval following restart and refusals for a foreign principal, invalid paths or altered content. 193 Community tests, five managed-host tests and strict Clippy passed. | apps/workspace/scripts/contract-uploads.mjs, apps/workspace/scripts/contract-upload-preview.mjs and apps/workspace/scripts/smoke-attachments.mjs |
| 0a48dfe | Fresh Community export resolved 27 local manifests, built offline, passed 193 Rust tests and ten CLI journeys and verified all 6,388 source checksums. Five PostgreSQL cases require a separate fixture. | scripts/community.py and docs/release.md |
| Finish waits | Pinned codec verified same-socket nonblocking timeout, disconnect, queued continuation, permission denial, terminal error, title and prefix lookup, ambiguous names and restart. All 32 storage tests and five managed-host tests passed. | apps/workspace/scripts/contract-finish.mjs and crates/storage/tests/finish.rs |
| Local handoffs | 201 Community tests, five managed-host tests and strict Clippy passed. The pinned sender contract verified legacy queueing, one modern steer, held edits and promotion after restart, and a synthetic provider invoking the real CLI. Unknown senders and a different host ID were refused. | apps/workspace/scripts/contract-senders.mjs and crates/daemon/src/agent_sender.rs |
| aaea38a | All five separate Hub cases passed on PostgreSQL 16.16. The isolated container was removed and the private engine was confirmed inactive. | scripts/ci/hub_postgres.py |
| CLI input and waits | 210 Community tests, five managed-host tests and strict Clippy passed. A synthetic Codex verified image-only input, private cleanup, exact UTF-8 file and stdin text, explicit timeout without cancellation, permission identity and settlement. The SSH fixture verified wait responses over the stdio bridge and child cleanup. | tests/prompt_journey.py, tests/ssh_journey.py and crates/client/tests/connection.rs |
| f8bb1b1 | Independent Community export: 27 local manifests, offline build, 210 Rust tests, eleven CLI journeys and all 6,401 source checksums passed. | scripts/community.py and docs/release.md |
| Provider switching | Pinned codec and Chromium verified Codex to Pi, history replay and native session reuse. The codec also covered switching back, held recovery, conflict rejection and live marker negotiation across two sockets. Policy revocation prevented execution on either provider. | apps/workspace/scripts/contract-switch.mjs, apps/workspace/scripts/smoke-switch.mjs and crates/daemon/tests/switch_policy.rs |
| CLI streams | Interactive direct and synthetic SSH sessions emitted exactly one copy of replayed and live output. A reconnect fixture delivered sequences 1 through 7 despite a gap, overlap and dropped connection. | crates/client/tests/connection.rs and tests/ssh_journey.py |
| ACP cleanup | Under simultaneous test workloads a command inventory returned before the temporary ACP child could close. An offline delayed-close fixture passed eight concurrent runs after reserving time for the close acknowledgement and EOF within the probe deadline. | crates/catalog/tests/commands.rs |
| d9e4d4f | 225 Community tests and five managed-host tests passed, as did strict Clippy. The independent export contained 27 local manifests, passed the same 225 tests and eleven CLI journeys, built the optimized CLI and verified all 6,411 checksums. Five external PostgreSQL tests are separate. | scripts/community.py and docs/release.md |
| Reconnect and fork | The pinned codec verified cursor checks, deduplication, socket-local release and live delivery. Production Chromium branched from an earlier reply and sent one history attachment to a new native session. The later turn was absent and the original log was unchanged. | apps/workspace/scripts/contract-freshness.mjs and apps/workspace/scripts/smoke-fork.mjs |
| Whole-turn history | 233 Community tests, five managed-host tests, strict Clippy and formatting passed. The codec verified older pages, incremental delivery, stale epochs, a restored database with an ahead cursor, a cold host and typed errors. Chromium checked branch, reconnect and rewind. | crates/storage/src/whole_turns.rs and apps/workspace/scripts/contract-freshness.mjs |
| Linux startup diagnostic | All 18 pairs (36 starts) completed for the optimized d9e4d4f CLI and two frozen source workers. The initial interrupted run and package limitations are documented separately. | docs/performance.md and benchmarks/host_startup/README.md |
| Packaged hosts | 27 starts, 81 authenticated reconnects and 81 shell round trips completed with the d9e4d4f release and two pinned npm releases. Severe disk contention required a longer timeout; use these results for diagnosis only. | docs/performance.md and benchmarks/README.md |
| Workspace annotations | The pinned codec passed catalog deltas, subscription release, rename collisions, title and pin updates, metadata patches, agent labels, creation replay and restart. Chromium verified sidebar persistence in a fresh profile, inline cancel, unpin, unassign and live title reset. The CLI kept shared-directory workspaces separate. | apps/workspace/scripts/{contract,smoke}-labels.mjs and tests/workspace_annotations.py |
| Project names | CLI and pinned codec verified rename, registration replay, errors, isolation, reset and restart. Two Chromium profiles observed the same rename and reset. Archive revisions and fresh Paseo imports retain the resolved and fallback names. | apps/workspace/scripts/{contract,smoke}-projects.mjs, tests/workspace_annotations.py and crates/migration/tests/import.rs |
| Directory recovery | 247 Rust tests, five managed-host tests and strict Clippy passed. The pinned codec checked three independent cursors, invalid requests, scope changes, live ownership, missed removals and restart. Chromium used incremental changes after a deliberate disconnect. The Hub retry fixture now checks the actual timing boundary with a controlled clock. | apps/workspace/scripts/{contract,smoke}-directory-sync.mjs and crates/hub/src/replies/tests.rs |

The Rust tests and WebSocket contract run against synthetic providers, temporary
worktrees and loopback services. The SSH fixture does not contact a real SSH server.
The relay journey runs two isolated homes. A separate PostgreSQL 16.16 fixture
exercised Hub using two connections. Identity and SIEM tests use local substitutes;
the billing journey does not charge a card.

The self-hosted runner jobs have been exercised as local Docker commands. The
offline export built at 3f90d63. The fresh client pipeline at 77eb9d3 passed 1,210
protocol tests plus Expo/WASM export and browser tests. Deployment validation
included Compose, Helm renders, systemd verification and restricted containers for
the host, Hub, relay, management and managed host. These are not GitHub run records.
The repository deploy key allows push but not Actions or repository administration.

## Local tool integration

The `8c491d6` Linux build passed the five journeys in
`integrated-tools-journeys-01.log`: profile reload and scoped usage, caller
heartbeats, permission decisions under a race, disconnected paired-host
inventory, and new-agent schedules. A malformed profile reload retained
the last valid settings. The permission fixture sent just one native decision
per request; callers could not answer for themselves, ancestors, siblings or
agents outside their workspace. The offline host listing retained registration
IDs and no pairing credentials. Account matches are provider-level, and no
live provider, forge or audio service participated.

The earlier combined run hit storage stalls during startup, manual dispatch
and shutdown. Six journeys passed using a foreground fixture that checks its
own PID and waits for the final checkpoint (`3e95a11`, evidence
`combined-foreground-01.log`). A repeated request after restart preserved
one agent, the held queue and the original message ID. An explicit steer
that the provider declined remained queued without interrupting the turn.
Archive preserved user changes, untracked files and separately archived
agents. Legacy response envelopes and scoped retry keys passed all eight
MCP tests. Scripts and terminal checks passed separately. Full provider
callbacks, system prompts, forced checkout deletion and remote PR checkout
remain open.

The Hub fixture at `c40cab7` passed five separate databases on PostgreSQL
16.16, including durable reply claims, calendar catch-up, worker leases,
event replay and signed association filters. Earlier runs hit SQLSTATE 57014
and delayed container startup. The runner now builds once before creating
the isolated server, runs one named executable per case and reports SQLSTATE
per database. It keeps ordinary five-second statement and four-second lock
timeouts. The final log is `hub-postgres-direct-06.log`; Docker confirmed
no containers or volumes remained afterward.


At 8ecc20b the real CLI, companion, daemon and terminal worker passed the
workspace, provider, activity, schedule, terminal and script journeys, plus
the original host and service journeys. Tests used Linux PTYs and disposable
local providers. Managed-host formatting, strict Clippy and six tests passed.
The new schedule cases covered relative-expiry retries, changed-key input,
manual run replay, target separation and history. Activity tests omitted
retired events and raw provider failures. A bound terminal kept its name
and workspace across daemon restart, accepted modified and literal keys
and refused a terminal owned by a different workspace.

The stdio fixture starts a temporary daemon, opens two workspaces on one
directory and verifies filtering, explicit launch context, archival,
metadata patches, prefix handling and persistence across two restarts.
Run tests/mcp_workspace_journey.py with an absolute path to the CLI and
the companion alongside it. The provider handoff in contract-senders.mjs
also checks the host, agent and workspace identifiers. At d26df22, the
settings journey set and cleared a synthetic Codex model, thinking option
and features, preserved unrelated labels, and refused mode changes by the
target agent. Two workspaces shared cached controls but not saved settings.
The script journey preserved the final terminal ID and exit code when
stopping a removed definition. The provider journey covered scoped draft
controls and error redaction. One worker probe initially missed readiness;
three worker reruns and the integrated run passed. No live account was used.
Linux worker tests cover idle registration loss, replacement and a live
PTY. The integrated host and reconnect journeys passed with this worker.

## Standalone Community evidence

At 8c491d6 the offline container verified 6,473 source files, 27 manifests
and the private upload cases. Its worktree-interruption test exceeded a
fixed five-second wait for Git and the setup marker on a loaded volume.
The fixture now detects early worker exit and gives preparation a bounded
90 seconds. No product deadline changed. All five worktree creation tests
and workspace formatting passed in evidence/worktree-setup-budget-01.log.
Both container and volume inventories were empty after the failed run.
At 5a84278 all six managed-host tests and strict Clippy passed in
evidence/managed-profiles-01.log. These are local checks, not Actions runs.

Export 13 at 582f321 contained 6,432 checked files, 27 local Cargo manifests
and no private workspaces or Git history. The independent offline build and
255 tests passed, with the five isolated PostgreSQL checks skipped. All 13
journeys passed: host, workspace annotations, MCP workspace tools, prompts,
crash, home recovery, index, rewind, backup, services, SSH, pairing and
tunnels. All SOURCE.sha256 entries still matched after testing. See the
local build evidence in evidence/community-13.log. Later commits need a
fresh export before release qualification.

## Site and storage

At 33ef019, worktree target directories were isolated after a worker reused
a stale local forge and storage library. The 20-path audit passed from main
and voice-output on the same slot. The worktree check rejected explicitly
inheriting the main target directory.

The 4a711cd Community run passed the scheduler, access and storage checks
but failed all five tests in the terminal worker target. The process
registration waits expired before the records appeared. See the original
evidence/watches-session-schedules-01.log. A separate retest covers changes
to the temporary publication path.

On 2026-12-15, the source, output, cache and private deployment identity
moved into the existing Meshify work area. All 26 linked worktree HEADs
were preserved and the root-level project directory was removed. The
development guard passed all 20 path checks and a push to the private
remote succeeded at 39e162a. See [workstation.md](workstation.md).

The pilsner.app preview passed the Chromium checks at widths 320, 390,
768, 1024 and 1440. The full Rust service also passed six desktop and
mobile routes, account lookup and a disposable inquiry. The standalone
export passed Wrangler 4.173.1 dry run. The 14 public files matched their
ZIP entries under build/pilsner/release/pilsner-app-preview-02. No live
deployment or Cloudflare authorization was established.

## Reproduce

## Roam collaboration continuation

The current handoff is consolidated in [docs/handoff.md](handoff.md). The main
README and `Pilsner-AI/.github` organization profile were refreshed and pushed;
the `.github` repository now has the current product profile, logo assets, and
one-product release language.
The initial GUI-first swarm slice is now present: validated Rust DAG definitions,
SQLite persistence, versioned list/create/control RPCs, and a workspace Swarms
panel with visual node columns, budgets, and run controls. See [swarms.md](swarms.md).

The Roam wire path now enforces workspace membership authority for snapshots,
invites, presence, role changes, and revocation. Membership writes use durable
revision checks and append audit records; subscriptions return a revisioned
collaboration change payload. The client exposes typed collaboration RPCs and
the workspace header now opens a People panel with presence, role selection,
invite creation, and offline/reconnect feedback. Rust storage tests cover role
transitions, stale revision rejection, revocation, and audit ordering. The
client package builds successfully; the app typecheck still reports the two
pre-existing unrelated errors in the rewind helper and turn-collapse model.
The Hub now persists organization-backed memberships for SQLite and PostgreSQL,
exposes list/upsert/revoke endpoints with `configure`/`projects:read` scope
checks, and applies the same optimistic revision and audit rules.
The hosted Remote crate now includes a content-blind channel router with device
revocation, ticket replay rejection, bounded queues, and per-channel frame
limits; opaque-frame and fail-closed tests pass.
Local collaboration storage now includes comments and idempotent scoped-action
receipts, with daemon handlers enforcing participant/editor capabilities before
writing either record. Protocol validators and typed client methods cover
comment creation and listing; the focused storage test passes.
Invite redemption now atomically creates the membership and audit event,
rejects expired or reused tokens, and exposes a typed client/daemon request
path.
The current source also passed the owner pairing QR browser journey at the
default and 320px compact viewport. A release-profile Linux candidate was
rebuilt from the synchronized source; its archive is
`/srv/meshify/.meshify-work/build/pilsner/release/pilsner-linux-x86_64-0.2.0-beta.3-5e6d89e0.tar.gz`
with SHA-256 `cbfc86bb226814f386899264761fa281212511de1705e8a991cca56ef82d3d4a`.
The verifier correctly keeps it non-publishable while native, external
integration, commercial, and three inventoried parity records remain open.
After the comments/action migration, the release candidate was refreshed from
the synchronized source head. The release script records the exact source
commit, archive path, digest, and remaining qualification blockers in its JSON
manifest under `/srv/meshify/.meshify-work/build/pilsner/release`.

Run the locked checks in README.md, then the host, index, pairing and SSH Python
journeys with the built CLI as their only argument. For browser testing use Node
22, building the client first as documented in parity.md. Build the whole Rust
workspace for the terminal, relay, MCP and automation companion binaries.
Use a short temporary path on Unix for terminal worker sockets. Integration logs
and local benchmark data belong under the build volume, never in customer homes.
