# Pilsner work queue

Each row has an owner, a concrete exit check and a reference to the result.
Update this file when a task starts, changes hands, is blocked or passes.
Keep completed evidence in [progress](progress.md), release dependencies in
[backlog](backlog.md) and individual compatibility checks in [parity.json](parity.json).

| Task | State | Owner | Exit check or evidence |
| --- | --- | --- | --- |
| Public README, org profile and multi-harness import | Verified locally and published | Coordinator | README now includes product/mobile imagery, repository navigation, Rust-first/self-hosted badges and `docs/imports.md`. Paseo, T3 Code, Codex, OpenCode and portable Claude/Pi/Oh My Pi/ACP/Copilot/Muse transcript paths are documented and tested with `agent_import_cli_journey.py`. Organization profile source includes mobile and plan/review imagery; the installed App/SSH identities remain read-only for `.github` publication. |
| Current Community snapshot and Linux candidate | Candidate verified; production withheld | Coordinator | Export from `19f02b42` contains 7,381 source files and the parentless public rehearsal commit `b5937e486f9b0dc6855f2b44f0f163279a6259f9`. Linux candidate archive `release/rc-19f02b42/pilsner-linux-x86_64-0.2.0-beta.3-19f02b42.tar.gz` passed package verification (SHA-256 `ce28d9232acafc28aa4e6d8ad56cf0e36dcb883883b279f75863af38a04ebf35`). Stable publication remains blocked by five parity rows and current platform/integration/commercial evidence. |
| M9 Linux beta refresh | Verified locally and published as prerelease | Coordinator | Seven release executables, legal files, package reproducibility, strict Clippy and package verifier passed. Private `v0.2.0-beta.3` now contains the `92cbf87c` archive. |
| Current Claude real-provider qualification | Partial; parity remains open | Coordinator | Current Rust Chromium run: native task-list case passed, six background/monitor cases failed, and Claude permission steering timed out without a permission prompt. See [current Claude evidence](evidence/web-claude-current-20261228.md). |
| M0/M9 Community export | Verified locally | Coordinator | Independent export from `a401dc72653aa64225652c1468d2ddd1ef4e2cb9` passed exact file checks, 29 manifests and 172 offline journeys. See [evidence](evidence/community-current-a401dc72.md). |
| M5 native Hub trigger retry | Verified locally | Coordinator | Codex, Claude, OpenCode, Pi and OMP native trigger cases passed after the bounded cold-start timeout was raised to 30 seconds. See [evidence](evidence/hub-trigger-native-current-20261228.md). |
| M3 Codex permission steer | Codex verified locally | Coordinator | The real Codex browser case passed through plan rejection, reload, and stale decision refusal. The shared parity row still needs the Claude case. See [evidence](evidence/codex-permission-steer-20261227.md). |
| M2 usage provider output bounds | Verified on runner | Coordinator | Bounded Antigravity stdout now returns the size refusal before child-exit races. 21 usage tests and 20 repeated oversized-output runs pass. GitHub Actions run `52132636919` passed route, core and result. See `docs/evidence/usage-antigravity-limit-20261227.md`. |
| M4.09 Android Metro dependency | Repaired locally | Desktop worker and coordinator | `@getpaseo/highlight/dist` was missing from the isolated build cache; `npm run build:highlight` restored it and Metro started cleanly. Pairing still needs a live current-source emulator run. See `docs/evidence/mobile-pairing-dependency-fix.md`. |
| M3 keyboard native sources | Verified at source level | Coordinator | Native shortcut/routing, app configuration and Chromium adapter suites passed; physical iOS/Android remains separate. See `docs/evidence/keyboard-native-sources-20261227.md`. |
| M3 Xcode editor target | Verified at contract level | Coordinator | 34 editor registry/runtime tests passed, including Xcode discovery and macOS launch argument construction. See `docs/evidence/desktop-xcode-target-20261227.md`. |
| M0/M9 upstream vendor release scope | Excluded for Pilsner | Coordinator | Paseo-only EAS and npm Trusted Publishing headings are explicitly excluded with rationale in `docs/evidence/upstream-deployment-exclusions-20261227.md`; local native and Community distribution remain tracked separately. |
| M0.08/M9 CI beta 3 regression repair | Verified on runner | Coordinator | Aligned the web package version and generated notes with `0.2.0-beta.3`; extended the indexer rename watcher test's bounded timeout for loaded runners. `bundle-release-notes.mjs --check` and all six indexer tests pass locally. GitHub Actions run `52128774941` passed route, core and result on `bb143aa8`. |
| M9 release signing | Verified in rehearsal | Coordinator | [Offline signer](signed-updates.md), digest refusal, key separation, monotonic refresh and real beta CLI check. See signer-tests-229.log and signer-rehearsal-228.log. |
| M3 Codex rewind continuity | Verified locally | Wire worker | [Native rewind](evidence/codex-loopback-222.md) kept the real tool-written bytes. Three runs passed same-socket continuation and delayed cold unarchive. The exact ff7814fa pair restored the worktree. |
| M2/M3 native provider state | Verified locally | Wire and browser workers | [OpenCode](evidence/web-227-opencode.md), [Pi rewind](evidence/web-231-pi-rewind.md), [Claude plans and reports](evidence/claude-loopback-231.md), and [Kimi and Hoplite](evidence/web-234-acp-vendors.md) passed with isolated profiles and local model endpoints. |
| M2/M3 native provider commands | Verified locally | Coordinator, wire and browser workers | Real Codex model retention, goal clear, rejected plan and bundled MCP detail checks passed. Real Claude workflow, child ownership, task inventory, plan privacy, file rewind, Hub delivery and restart passed. See `web-240/qualification.md`, `claude-subagent-240.md`, `claude-rewind-240.md`, `web-245/qualification.md` and `hub-claude-243.md`. |
| M3 packaged browser | Verified locally | Desktop worker | [Snapshot invalidation and command scope](evidence/desktop-241.md) passed in Electron. Legacy skill import preserves the profile and refuses retired/unknown entries. |
| M3 mobile composer and overlays | Verified locally | Desktop worker | Android 16 emulator passed containment and all 16 command/file autocomplete permutations with open, before and after keyboard states. See [mobile-242](evidence/mobile-242.md) and [ordering](evidence/mobile-242-ordering.md). |
| M0 ACP catalog release drift | Verified locally | Coordinator | App and Rust recipes agree for 16 package-backed profiles. Thirteen exact npm/PyPI pins updated; offline and registry checks plus focused catalog tests pass. See [ACP release rehearsal](evidence/acp-release-245.md).
| M2 Claude task inventory | Verified locally | Browser worker | Real Claude TaskCreate/TaskUpdate/TodoWrite normalized to bounded task rows; workflow and child history preserved on restart. See [Claude task evidence](evidence/web-245/qualification.md).
| M1 schema 34 recovery | Verified locally | Coordinator | host-239.log: v33 to v34 preserved original host and creation receipt; restored pre-upgrade snapshot with v33. Seven child history tests and Claude privacy checks passed. |
| M4.13 legacy workspace ownership | Verified locally | Coordinator | [Import and restart](evidence/legacy-ownership-231.md) passed both Chromium cases and the source-preservation regression. |
| M3.10 trusted Git remotes and Changes pane | Verified locally | Desktop worker and coordinator | The current Rust-backed Chromium Changes pane suite passed 67/69 cases with two intentional Rust subfolder-scope skips; focused push/upstream recording passed. See [current Changes qualification](evidence/browser-changes-current-20261227.md), [sole named remote](evidence/browser-changes-230.md) and [transfer qualification](evidence/changes-pane-git-transfer-20261227.md). |
| M8 billing cycle | Verified in Stripe test mode | Coordinator | [Signed renewal and offline revision 3](evidence/stripe-sandbox-20261226.md), including end-of-term cancellation. Verify public webhook delivery separately. |
| M9 native numbering and packaging | Verified locally | Coordinator | 11 native number tests, five independent lockfiles and all four signed archive journeys passed on 0.2.0-beta.1. See release-readiness.md. |
| Local cross-workspace child delegation | Verified locally | Wire worker and coordinator | [Host and MCP](evidence/delegation-220.md), [browser grants and completion](evidence/browser-local-delegation-223.md) and delegation-combined-225.log cover exact grants, stale proofs, revocation, archive, detach, restart and receipt replay. |
| Self-hosted relay deployment | Verified locally | Wire worker | Chromium recovered the Observe conversation after replacing the Rust relay. Same turn, new output, no duplicates, and owner revocation checked. See [relay-deployment-221](evidence/relay-deployment-221.md). |
| M0.08/M0.10 runner and graph | Verified on main | Coordinator | Core run 52017579340 verified the source cache. Run 52020479941 resolved all five Cargo graphs and submitted the snapshot for 0b9e4b15. |
| M9.10 Community requalification | Verified locally | Coordinator | Export fd63cc6d passed 7,345 exact files and 172 offline journeys including corrected provider-log arguments. GitHub run 52059502891 passed all jobs on dfbcbab5. Refresh on the next candidate. |
| M2/M3 child agents | Active | Browser and wire workers | Cross-project grants, real completion counts and local tab cases passed. Paired-host child creation and project routing are still open. |
| M3.18 restart recovery | Verified locally | Wire worker and coordinator | See restart-recovery-219.md. Only confirmed graceful Codex interruption is eligible. No crash replay. |
| M3/M4 native Android | Active | Desktop worker | Explorer, autocomplete and actual [Hermes stall](evidence/mobile-221.md) passed on the development APK. Verify overlays and owner pairing. |
| M9.02 terminal response | Active | Coordinator | Match exact bytes in saturation and paced trials and compare with numbered screen and DOM probes. |
| M2/M3 Codex speed and context | Verified locally | Coordinator | Desktop and compact selection, account changes and all 16 meter cases passed. See provider-browser-215.md. |
| M3.09/M3.12 editor and tabs | Verified locally | Desktop worker and coordinator | Single CodeMirror and drag contexts. See settings-browser-213.md and workspace-controls-213.md. Integrated directory, Explorer and archive cases passed 21/21. |
| M4.04 paired routes | Verified locally | Wire worker and coordinator | Two Chromium cases, four framing tests and scoped direct, paired and reconnect cases passed. See paired-route-compression-20261227.md. |
| M9 public downloads | Verified with release fixtures | Coordinator | Stable and beta selection, promotion, SHA-256 and metadata rejection passed in Chromium and the static exporter. Public releases and production activation remain open. |
| M3.07/M3.18 project picker and Help | Verified locally | Coordinator | 22 project picker checks, 14 project/draft/host checks, six Help checks. See workspace-picker-206.md and app-help-205.md. |
| M5 trigger grants and channel tools | Verified locally | Coordinator | Authored-worker revision and refusal journeys passed. Schema 27 passed 46 PostgreSQL checks after claim changes in postgres-218.log. Verify external delivery separately. |
| M2/M3 archive on merge | Verified with real GitHub fixture | Browser worker and coordinator | Real GitHub PR creation, merge, Rust worktree creation, automatic archive, manual restore and post-restore latch passed. See `docs/evidence/auto-archive-real-20261227.md`. |
| M1.02 deployment password | Verified locally | Coordinator | Launch-only verifier, explicit client target, private child environments, rotation, live reload and supervised replacement. See [evidence](evidence/launch-password-185.md). |
| M9.02 browser load | Active | Coordinator | All four diff cases passed under sixfold CPU slowdown; 10 replica writes and zero duplicates. See diff-scroll-199.md and browser-host-194.md. Terminal burst latency remains open. |
| M2/M3 archive recovery | Verified locally | Coordinator | d2b6855b: two sockets receive agent updates on archive and restore. Exact resume, stale snapshot, independent restoration, release and retained bytes passed. See archive-restore-184.log. |
| M5 continuation and replies | Verified locally | Hub worker and coordinator | Mapped steering, implicit replies, run links, 43 PostgreSQL scenarios and a two-step restore drill passed on schema 26. |
| M9.09 Linux release rehearsal | Verified with test key | Coordinator | 191020ff passed four signed test install, upgrade and rollback checks with authenticated worker and reproducible archive. See release-readiness.md. |
| M8.13 signed invoice intake | Verified in sandbox | Coordinator | Hosted Checkout, Stripe CLI forwarding, paid seat increase, offline revisions, stale refusal, account recovery and period-end cancellation passed. See stripe-sandbox-20261226.md. Test clocks and public endpoint remain unqualified. |
| M0.06/M3 behavioral checks | Active | Wire, desktop and browser workers | Qualify outstanding protocol, packaged desktop and Chromium scenarios in isolated worktrees; attach individual test evidence to the ledger. |
| M8 paid plan changes | Verified locally | Coordinator | `0bf2733a` advances stored expiration on a paid `subscription_update` and keeps quantity/proration behavior intact. Billing tests and strict Clippy pass. |
| M0.09 client dependencies | Verified | Coordinator | Axios 1.22.0 clean install, web build, type check, native/Wasm parity and packaged Linux desktop passed. GitHub reported zero open alerts after a6b32364. Review remaining upgrade PRs separately. |
| M2/M3 settings | Verified locally | Coordinator and settings worker | Owner speech settings, command adapters, isolated log rotation, web assets and restart preflight passed. See advanced-speech-157.md, host-logging-157.md and web-bind-deployment-157.md. No live speech engines used. |
| M1/M2 lifecycle | Verified locally | Coordinator | Seven lifecycle browser checks passed twice, including frozen worker, parent, PTY and process-loss checks. Nested creation, Codex reload, interrupted receipt and burst regressions passed in integration-158.log and reload-158.log. |
| M3.12 desktop | Active | Desktop worker | Packaged Linux viewport, scoped click, chrome, attachment, command installation, shell and SSH checks passed in desktop-integrated-197.log. Continue remaining native platforms and browser operations. |
| M3.05 chat | Verified locally | Client worker and coordinator | Chat scrolling, live Thinking and delegated agent and heartbeat turn boundaries passed; plugin-dependent browser cases stay separate. See chat-browser-156.md. |
| M5 execution | Verified locally | Hub worker and coordinator | Both frozen clients and 30-event catch-up across the live boundary passed. See hub-execution-catchup-20261226.md and integrated-host-158.log. |
| M3.07/M3.09 browser verification | Active | Coordinator and workers | See chat-desktop-162.md and browser-permission-159.md. Resolve queue and follow-up timing, file authority and remaining native integrations. |
| M4.09/M9.07 Android | Active | Mobile worker | Current APK: relay reconnect, native Markdown, fold/resume, Usage gesture, toast, tool sheet and attachment persistence. Continue camera QR, shared keyboard and native-device checks. |
| M2/M3 rewind, terminal and timeline | Verified locally | Rust workers and coordinator | 79 Chromium passes plus one plugin skip in browser-156-integrated. Terminal input and turn starts decoded at both pins. See docs/evidence/browser-terminal-20261226.md. |
| M2 provider updates | Verified with operator fixture | Runtime worker | 24 real wire messages accepted by the pinned decoder. Local owner starts configured commands; live vendor installs remain open. |
| M9.10 Community export | Active | Coordinator | b029e0c8 passed exact source set (7,232), 29 independent manifests, all Rust tests and 153 offline journeys. Repeat 155 with the new deployment and structured timeline tests at 0f3e6caf. |
| M4.04 connected hosts | Verified locally | Hub worker and coordinator | ACK isolation, revocation and reconnect passed both codecs. See host-link-flow-20261226.md. Tailscale is a synthetic local deployment. |
| M4.07 device rotation | Verified locally | CLI worker and coordinator | Scoped single-use replacement, identity and endpoint pins, explicit prior-device revocation. See host-154-integrated.log. |
| M5 delivery and recovery | Verified locally | Hub worker and coordinator | 34 PostgreSQL cases on schema 22, dump/restore migration, signed chat affinity and uncertain reply reconciliation. Live third-party delivery remains open. |
| M8 paid capacity changes | Verified in sandbox | Coordinator | [Hosted checkout to offline import](evidence/stripe-sandbox-20261226.md). Qualify real webhook delivery, cancellation and renewal next. |
| M9.09 Linux updates | Verified locally | Distribution worker and coordinator | Two distinct signed local test releases, 0.1.0 to 0.1.1. Supervisor upgrade, rotation, preserved PTY and port, cancel and refusal tests in daemon-update-160.log. Signing is a fixture. |
| M0/M9 release correction | Verified | Coordinator | Private Linux prerelease, corrected notes, manifest and SHA-256. No long soak. See production-release.md and release-readiness.md. |
| M9 candidate rebuild after forge hardening | Verified locally | Coordinator | Seven Rust release executables rebuilt from `4b595fbdb4836effe0c06b7ff176274a117dc322`; full workspace tests, strict Clippy and reproducible package checks passed. See `docs/evidence/release-candidate-4b595fbd.md`. |
| M9 current beta candidate package | Verified locally | Coordinator | Current main `2bdb61eda1cb880b55a6e099bf8eaaf7b4e6ac0a` packaged with SHA-256 `87d90136a7c0368dbf4b98cbbd14de66daf720ebe026c975f77bb967ad906778`; package verifier passed. See `docs/evidence/release-candidate-2bdb61ed.md`. |
| M0.06 ledger audit | Active | Coordinator | 1,547 verified, 115 excluded and 7 inventoried. All wire rows have scoped evidence or plugin classification. Continue remaining browser, distribution and native cases. |
| M1/M2 host isolation and provider adapters | Verified locally | Coordinator and CLI worker | Ambient settings ignored, rotating local tokens, native MCP configuration and admission validation. See host-153-integrated.log, rust-153-focused.log. |
| M2/M3 setup and recovery | Active | Coordinator and CLI worker | Relay, voice, hostnames and synthetic project history passed. Check tools, provider install, mobile setup, draft checkpoint and long-stream cleanup in Chromium. |
| M5 Hub sessions and attachments | Verified locally | Hub worker and coordinator | 33 PostgreSQL cases, SQLite route fixtures and private connector staging. Live third-party delivery remains open. |
| M6/M7 identity and audit holds | Verified locally | Enterprise worker and coordinator | Real Keycloak OIDC + SAML, hold retention, restart, rollback guard and admin console. See progress.md. |
| M9 distribution | Active | Coordinator | Refresh Community export and CI after integration. Complete native, performance, vendor and commercial runs in backlog.md. |
| M9.15 initial release packager (historical) | Implemented and verified locally | Coordinator | `scripts/release_candidate.py` packages the Linux binaries and legal files under `/srv/meshify/.meshify-work`, writes SHA-256 manifest evidence, and refuses `--production` while parity, stability, native, external-integration or commercial evidence remains open. `scripts/release_candidate_test.py` passes candidate packaging and production-gate checks; current production refusal lists 14 inventoried parity rows plus the four operational gates. |
| M0.06 provider, storage and UI parity evidence (2026-12-25) | Verified locally; CI queued | Coordinator | Provider fixture journeys promoted 17 bundled provider rows; schedule, Git process limits, persistence handles and runtime metadata promoted 5 storage rows; production Chromium smokes promoted 3 screen and 3 browser rows. Ledger: 914 verified, 657 inventoried, 96 excluded. Evidence: `docs/evidence/provider-surfaces-20261225.md`, `docs/evidence/storage-model-surfaces-20261225.md` and `docs/evidence/ui-web-surfaces-20261224.md`. |
| M9.15/M9.10 corrected artifacts and CI | Verified on runner; release gates remain open | Coordinator | CI run `51697263980` passed route, core, browser, Community, managed-host and result. Linux package SHA-256 is `ce64fbd6c48d2cd581bf74c4304b969a45dfaa08565031736726a807a62ca8b9`; Community export `community-299a04e7` contains 7,101 checksummed files. |
| M3.14 terminal attention CI regression | Verified locally; CI queued | Coordinator | CI run `51693812973` exposed a stale `finished` upsert before the expected `error` state. Terminal attention now uses the committed directory transition, and `contract-workspace-attention.mjs --automatic-only` passes with restart and modern/legacy routing. `cargo test --locked -p pilsner-daemon --lib` passed 121/121 and strict daemon Clippy passed. |
| M0.07 guarded workspace verification (2026-12-25) | Verified locally | Coordinator | `scripts/meshify-run finaltest cargo test --locked --workspace` passed all workspace unit, integration, policy, provider, relay, Hub, migration, storage, workspace and doc-test suites with zero failures. Cargo home and target were isolated under `/srv/meshify/.meshify-work/build/pilsner/`. |
| M3.14 permission attention directory reconciliation | Verified locally; CI queued | Coordinator | Permission requests now update `requiresAttention` agent directories across sockets and resolution removes the row without relying on a durable directory sequence. `cargo test --locked -p pilsner-daemon --lib` passed 121/121, and `apps/workspace/scripts/contract-host.mjs` passed through archive, directory, terminal and protocol contracts. |
| M2.06 deterministic Rust mock provider | Verified locally | Coordinator | `cargo test --locked -p pilsner-providers` passed all provider unit/integration suites after instruction validation was moved ahead of the mock launch shortcut. |
| M1.11 Rust-backed E2E host harness | Verified locally | Coordinator | Plain `.mjs` supervisor, Rust runtime credential discovery, Pilsner storage-key migration, shared disposable-host credential and supervised restart path pass. Rust fixture smoke and the lifecycle browser journey passed. Evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/rust-e2e-harness-20261224.json`. |
| M9.10 Community export 152 | Verified locally | Coordinator | Export from `6dd9b3ddd06010b355a0712b5375effed95b381e` passed the guarded offline check: 7,100 source checksums, 32 Cargo manifests, 28 npm manifests, 29 independent Cargo packages and all 142 offline journeys. Export: `/srv/meshify/.meshify-work/build/pilsner/release/community-152-6dd9b3dd`; evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/community-export-152-20261224.json`. |
| M3.14 browser archive qualification | Verified locally; CI typecheck repair pushed | Coordinator | Rust archive-head snapshots/deltas now arrive on all open pages, archived snapshots rehydrate after active-directory removal, correlated worker error frames now settle their request waiters, and host-wide cleanup removes pane and compact-sheet tabs while preserving hidden intent. The non-UI Chromium archive-tab gate passed locally; protocol archive coverage is 8/8. The browser typecheck repair adds the correlated error reply exception and a declaration bridge for Gorhom's compiled internal provider. |
| M0.08 self-hosted runner storage follow-up | Blocked externally | Coordinator | GitHub run `51614948056` failed before checkout with `No space left on device` on `gaming-pc-solidityfinance-pilsner-01`. Local Meshify-backed verification remains healthy; do not rerun the workflow until the runner work/temp volume is repaired. |
| M5-M8 isolated service qualification | Verified locally | Coordinator | SSD-backed Hub PostgreSQL (31 scenarios), Enterprise management (full suite plus both fleet-scale opt-ins), managed-host, issuer and billing fulfillment all passed. Structured evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/hub-enterprise-commercial-20261224.json`. External customer deployment, IdP and Stripe live-mode checks remain open. |
| M9.10 Community export 151 (fixed writer) | Verified locally | Coordinator | Export from fixed `main` commit `1762b5645fbed1322121976d580f8b65439d6cce` passed: 7,099 source checksums, 32 Cargo manifests, 28 npm manifests, 29 independent Cargo packages and 142 offline journeys. Export: `/srv/meshify/.meshify-work/build/pilsner/release/community-151-1762b564`; evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/community-export-151-20261224.json`. |
| M0.06 persistence/protocol/configuration parity closure | Verified locally | Coordinator | Twenty-one rows were closed or explicitly excluded from existing storage, daemon, host-link, relay, Hub reply, configuration/journey evidence and the empty upstream speech shell. Bundled provider/usage evidence promoted 19 rows, the Community export promoted 121 CLI/flag rows, Hub/transport evidence promoted 41 rows, seven SDK journeys promoted 10 rows, four Chromium smoke fixtures promoted five UI/browser rows and Electron desktop smoke promoted six desktop rows to verified. Ledger: 884 verified, 687 inventoried, 2 implemented, 96 excluded. Evidence: `docs/evidence/bundled-providers-20261224.md`, `docs/evidence/cli-parity-20261224.md`, `docs/evidence/transport-hub-surfaces-20261224.md`, `docs/evidence/sdk-surfaces-20261224.md`, `docs/evidence/ui-web-surfaces-20261224.md` and `docs/evidence/desktop-surfaces-20261224.md`. |
| M9.10 Community export 150 | Verified locally | Coordinator | Export generated from `main` at `3dde19e4` (the subsequent `10591c4d` change only updates release documentation) passed the guarded check: 7,099 source checksums, 32 Cargo manifests, 28 npm manifests, 29 independent Cargo packages, the complete exported Rust suite and 142 offline Community journeys. Export: `/srv/meshify/.meshify-work/build/pilsner/release/community-150-3dde19e4`; evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/community-export-150-20261224.json`. |
| M9.16 release readiness | Blocked by required gates | Coordinator | Candidate remains non-publishable: parity evidence, native Windows/macOS/iOS/Android qualification, the intentionally stopped 24-hour stability gate, and external customer Hub/identity-provider/Stripe qualification remain open. Isolated Hub/Enterprise/commercial qualification passed. Candidate manifest: `/srv/meshify/.meshify-work/build/pilsner/release/pilsner-0.1.0-candidate-manifest.json`. |
| M9.03 writer trim contention fix | Verified locally | Coordinator | WAL high-water trimming now uses the independent checkpoint connection; 3 storage checkpoint tests, all 121 daemon library tests and strict Clippy passed. Evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/wal-trim-20261224.json`. The 24-hour stability gate remains open and was not restarted. |
| M0.06 wire/state parity evidence | Verified locally | Coordinator | Commit `5516bfc8` added direct evidence for five wire surfaces and two state surfaces; `scripts/parity.py` validates 663 verified, 707 inventoried, 95 excluded and 204 implemented entries. |
| M9.15 container package qualification | Verified locally | Coordinator | Community Hub/host/relay and Enterprise management/managed-host images built and smoke-tested after the CA bootstrap fix. Evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/package-build-20261224-success.json`. |
| M0.06 CLI parity evidence | Verified locally | Coordinator | Commit `726e1f2d` added direct evidence for 13 CLI aggregator surfaces; `scripts/parity.py` validates 656 verified, 714 inventoried, 95 excluded and 204 implemented entries. |
| M0.07 workspace test rerun | Verified locally | Coordinator | `cargo test --locked --workspace` passed under `scripts/meshify-run finaltest` on commit `2df5526f`; evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/workspace-test-20261224.json`. |
| M0.02 GitHub App repository access | Verified on main | Coordinator | Repository-scoped Pilsner GitHub App `pilsner-ai-internal-development` has confirmed `contents:write` access and pushed `60cedb0b` to `Pilsner-AI/Pilsner-Private`; remote verification is recorded in `/srv/meshify/.meshify-work/build/pilsner/evidence/github-app-push-20261224-60cedb0b.json`. |
| M0.06 configuration parity evidence | Verified locally | Coordinator | Commit `a32ab814` added direct evidence for seven configuration capabilities; `scripts/parity.py` validates 643 verified, 727 inventoried, 95 excluded and 204 implemented entries. |
| M9.10 Community export 147 | Verified locally | Coordinator | Clean export from `4e212c9b`: 7,099 source checksums with zero mismatches, 32 Cargo manifests, 28 npm manifests, the complete exported Rust test suite, and 142 offline Community journeys. Export: `/srv/meshify/.meshify-work/build/pilsner/release/community-147-4e212c9b`. |
| M9.10 Community export 146 | Verified locally | Coordinator | Clean export from `5d481238`: 7,098 source checksums with zero mismatches, 32 Cargo manifests, 28 npm manifests, complete exported Rust tests and 142 offline journeys. Export: `/srv/meshify/.meshify-work/build/pilsner/release/community-146-5d481238`. |
| M9.03 24-hour stability qualification | Failed; investigation open | Coordinator | `host-24h-45103492-r5.jsonl` stopped at 9,238 seconds with integrity `ok` and 190,690 confirmed turns, but 14 worker timeouts followed a writer-queue spike up to 13.9 seconds. The requested soak is stopped; do not restart it until writer contention is addressed. |
| M9.02 terminal/browser latency | Verified locally | Coordinator | Release CLI and worker passed raw and Chromium runs at 0 and 20 streams. The rebuilt web export now passes after fixing the scoped Gorhom modal context; Chromium p95 round-trip 15.8 ms and p95 DOM delivery 32.5 ms under 20 streams. Evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/terminal-browser-current3.json`. |
| M9.15 Linux production artifacts | Verified locally | Coordinator | Rebuilt locked release CLI and terminal worker under the SSD target, captured SHA-256 hashes, passed CLI help and isolated daemon start/status/stop. Evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/production-artifacts-20261224.json`. |
| M9.15 Linux release package | Prepared locally | Coordinator | Created `/srv/meshify/.meshify-work/build/pilsner/release/pilsner-linux-x86_64-0.1.0.tar.gz`, verified sorted contents, licenses, notice, README, CLI and terminal worker. SHA-256: `fc37e7de6a14e2c82c9dda73853783776ab6bc3b22ffae4938f9b647b36a577f`. |
| M2.03 terminal worker launch race | Verified locally | Coordinator | Added a per-host launch mutex around worker discovery so concurrent first-use requests share one registration. Formatting and all 121 `pilsner-daemon` library tests passed. |
| M3.02 Lucide and modal context compatibility | Verified locally | Coordinator | Added `components/ui/lucide-context.tsx`, moved the two app imports off the missing `lucide-react-native/context` subpath, and fixed `SheetHostScope` to use Gorhom's actual internal provider. Web export and Chromium terminal qualification pass; typecheck reaches only the pre-existing LayoutValue and third-party prop errors. |
| M6-M8 Enterprise and commercial locked tests | Verified locally | Coordinator | Enterprise, managed-host, billing and issuer workspaces passed locked SSD tests and strict Clippy. Both fleet-scale Enterprise tests and the billing outbox fulfillment test passed with the issuer binary. Evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/hub-enterprise-commercial-20261224.json`. |
| M3.03 web application build | Verified locally | Coordinator | `npm run build:web` passed with all client/protocol/relay/highlight/audio/plugin dependencies, Metro 6,326 modules, 26 bundles and 45 assets. Evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/app-web-build-20261223.log`. |
| M8.09 public site content | Verified and deployed | Coordinator | Added `/security`, `/integrations` and `/changelog` to the Rust export and sitemap. Production analytics passed on 59 pages; Chromium preview passed 58 public pages at five widths; contact worker tests passed 9/9. Wrangler dry run read 80 assets, and Worker version `f4ce51b2-7bc2-4490-9d25-0c92d2c6463b` deployed to both custom domains. Evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/site-live-deploy-20261223.json`. |
| M9.02 startup and memory comparison | Verified locally | Coordinator | 30 fresh and 30 warm Pilsner starts passed against both pinned Paseo hosts. Pilsner median startup: 127.8 ms fresh / 13.2 ms warm; median RSS 30,290 KiB. Evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/host-startup-941aeb56.json`. |
| M0.08 self-hosted CI filesystem isolation | Verified on runner | Coordinator | Runner run `51431381652` passed after the `umask 077`, Docker-work-volume tempfile and private runtime-directory fixes. The earlier skills-selection and terminal permission failures remain historical evidence; the corrected core job and CI result both passed. |
| M0.07 Rust workspace verification | Verified locally | Coordinator | `cargo test --locked --workspace` passed in the guarded SSD slot: 179 suites, 991 tests passed, 0 failed and 34 intentional ignores. Raw output: `/srv/meshify/.meshify-work/build/pilsner/evidence/workspace-test-e734351a.log`. |
| M1.09 Binary frame parity | Verified locally | Coordinator | `FRAME-121B620A7910`, `FRAME-1B4E4EA77F63` and `FRAME-E3736820B85B` now reference four protocol suites; 33 binary diff/demux/terminal/file-transfer tests passed. |
| M1.07 Browser host handshake | Verified protocol compatibility | Coordinator | `CAP-6CD64A953CD7` now has client handshake evidence plus 68 browser-automation schema tests. A real Rust browser broker remains a separate open implementation item. |
| M9.10 Community export 145 | Verified locally | Coordinator | `a466846b`: 7,098 exact source checksums, 29 independent manifests, full exported Rust workspace test suite, and 142 offline Community journeys. The export includes the corrected schema fixtures and dependency remediation. |
| M0.09 Dependency alerts 145 | Partial; Axios verified | Coordinator | `34be01b1`: Axios 1.21.0 resolves in workspace and desktop; `npm ls axios` is clean and the six DOM suites (25 tests) pass after generated package builds. Domutils alerts 389-400 are dismissed as tolerable risk because css-select 5 and React Native SVG require the domutils 3 adapter; forcing domutils 4 breaks selector calls. |
| M0.09 Dependency alerts 144 | Verified locally | Coordinator | `b0bdd543`: workspace resolves `es-toolkit` 1.53.1, `jsdom` 28.0.0, `@types/jsdom` 30.0.0 and `parse5` 8.1.1; both frozen fixture locks use parse5 8.1.1. Six DOM suites (25 tests), `npm ls`, two fixture installs and both Paseo CLI help smoke checks passed. GitHub alert closure is pending Dependabot refresh. |
| M2.04, M3.11 Terminal replay 142 | Verified against pinned clients | Rust replay now preserves hard-break boundaries by using each row's own wrap flag. The detached PTY journey, 14 terminal tests, 4 drain tests, 1 script test, 3 graphical bridge tests and the xterm comparator all pass for Paseo 0.20.1 and 0.21.3, including resize and live output. |
| M0.08 Integration 137 | Superseded by later green runs | Coordinator | The old pending snapshot `f9cef550` is superseded by successful ten-job runs `51388098884` (`e734351a`) and the subsequent terminal replay change. |
| M2.06, M4.10 Timeline notifications 138 | Verified locally | Modern and legacy live/history/restart captures, CLI rendering, both pinned schemas. See notifications-138-integrated-02.log. |
| M2.18, M5.07 Provider-native MCP session config 140 | Verified locally | Private bounded MCP server persistence, Codex/ACP launch forwarding, schema migration 29, daemon/provider tests, strict Clippy. |
| M1.08, M4.10 Selective timeline handshake 141 | Verified locally | CLI advertises selective_agent_timeline; socket-local subscription and legacy/modern delivery journeys pass. |
| M4.10 Mode icons 137 | Verified locally | Catalog, journey and validator workers and coordinator | Raw, compact, cached and live catalogs and mode responses match both pins. 41 Rust tests, CLI and reload checks, formatting and strict Clippy passed (icons-137-integrated-01.log). |
| M4.10 Provider visibility 136 | Verified locally | Storage, directory, contract workers and coordinator | 18 Rust passes, six client profiles, both pins, SDK and ACP fixtures, hash isolation, sync and live membership. See provider-136-integrated-01.log and provider-136-catalog-01.log. |
| M4.10, M3.05 Timeline projection 135 | Verified locally | Engine, fixture, validator workers and coordinator | Both pinned projections, direct and paired routes, 17 Rust tests, 768 deltas, rewind, formatting and Clippy passed (reasoning-135-integrated-01.log). |
| M0.08 Integration 133 | Verified on runner | Coordinator | b7af5396: all ten jobs in 50839591127 and graph submission 50839591467 passed. |
| M9.03 Checkpoint comparison 134 | Four runs timed out | Writer, recovery and timing workers and coordinator | 17632821 isolated release, 520, 364, 977 and 866 confirmed turns, zero missing durable completions. No scheduler change adopted. See performance.md and wal-134-*.jsonl. |
| M7.06, M8.06 History, rollback and expiry 133 | Verified locally | Store, HTTP, console workers and coordinator | CLI, signed rollback and replay, audit retention, exact expiry, two Chromium fixtures, 47 Rust cases, two ignored, formatting and strict Clippy. See policy-history-133-integrated-02.log. |
| M9.10 Community export 132 | Verified locally | Coordinator | 8c5cc698: 971 Rust passes, 34 ignored, 137 offline journeys, 29 internal manifests, 7,086 unchanged source checksums. See community-132-8c5cc698.log. |
| M9.10 Community export 140 | Verified locally | Coordinator | d935fab1: 7,097 exact source checksums, 29 independent manifests, full exported Rust test suite and 142 offline journeys. |
| M6.14, M7.06 Machine groups 132 | Verified locally | Store, contract, console workers and coordinator | 43 Rust passes, two ignored, two Chromium fixtures, strict Clippy and formatting. See machine-groups-132-integrated-01.log. |
| M1.09, M4.10 Project updates 131 | Verified locally | Policy, journey, pinned codec workers and coordinator | Both pins, six socket views, untagged opt-in, revocation for upserts and removals, no duplicates. See project-131-integrated-02.log. |
| M1.09, M4.10 Session event admission 130 | Verified locally | Rust, journey, pinned codec workers and coordinator | Two frozen daemons, both decoders, 18 Rust cases, six related journeys, malformed inputs and owner release. See event-130-integrated-01.log and event-130-existing-01.log. |
| M9.10 Community export 129 | Verified locally | Coordinator | f6834de7: 967 Rust passes, 34 ignored, 135 offline journeys, 29 internal manifests and 7,082 exact checksums twice (community-129-f6834de7.log). |
| M0.08 Integration 129 | Corrected on runner | Coordinator | 50832785915 browser fixture lacked background_agents, graph submission 50832785991 passed. Fixed at 5702f6ef; browser and Community passed on 50836421662. |
| M2.14, M4.10 Rewind surfaces 129 | Verified locally | Storage, fixture, validator workers and coordinator | Both pins validated search, prompt lists, freshness and fork boundaries. Six Rust cases, 768 deltas, formatting and Clippy passed (rewind-129-integrated-01.log). |
| M2.14, M4.10 Rewind epochs 128 | Verified locally | Storage, wire, pinned validator workers and coordinator | Two socket views, pinned cursor functions, replacement, restart, replay, crash, paired reads (rewind-128-integrated-01.log). |
| M4.10 Workspace status 127 | Verified locally | Journey, pinned schema workers and coordinator | Legacy and modern direct and paired replies, both pinned schemas, updates, heartbeat and status transition passed (workspace-127-integrated-01.log, workspace-127-paired-02.log). |
| M4.10 Background visibility 125 | Verified locally | Storage, wire, fixture workers and coordinator | Reproduced on baseline; corrected paging, sync and ownership across two sockets. Four Rust tests, five journeys and strict Clippy passed (visibility-integrated-125-01.log). |
| M0.08 Integration 123 | Verified on runner | Coordinator | 8b5e9140: all ten GitHub jobs in 50825149908 and graph submission 50825150018 passed. |
| M9.03 Stability attempt 126 | Failed | Coordinator | 20 timeouts after 34,360 confirmed turns, 13 additional provider records and an empty queue. Full integrity ok; a 22.464 s event commit preceded the timeout. See host-126-24h-01.jsonl. |
| M9.03 Admission timing 126 | Rehearsal passed | Storage and harness workers, coordinator | Five Rust and five Python tests, formatting, strict Clippy, 3,086 turns and 40 restart replays (host-126-rehearsal-01.jsonl). |
| M9.03 Stability rehearsal 9e32c495 | Rehearsal passed | Coordinator | Release binary, 20 mixed workers, 180 active seconds, two restarts and checkpoint diagnostics: 3,763 confirmed turns, 933 same-epoch replays, 40 restart replays, exact provider dispatch and SQLite integrity. Evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/host-soak-9e32c495-rehearsal.jsonl`. |
| M1.09, M4.10 Frame transport 124 | Verified locally | Rust codec and SDK workers, pinned journey worker, coordinator | Both pins in both directions, rejection, fallback, 184 Rust passes, six journeys, formatting and strict Clippy. See frame-integrated-124-01.log and frame-frozen-124-01.log. |
| M7.16 Canary recovery 123 | Verified locally | Fleet worker and coordinator | Eight and 1,000 machines, all inventory pages through preview, selected publication, outage and recovery (fleet-canary-123-release-01.log). |
| M1.13 Crash evidence 123 | Diagnostics verified | Recovery worker and coordinator | Both scenarios and synthetic startup failures passed with the 12-second bound; original cause unknown. See 1a201356. |
| M7.06 Policy rollout 122 | Verified locally | Storage, console, HTTP contract workers and coordinator | Preview and publish, CLI replay, denied access, audit capacity and both Chromium suites. 39 Rust tests and strict Clippy passed (fleet-publish-122-integrated-01.log). |
| M9.10 Community export 120 | Passed on retry | Coordinator | f2823b0d: 958 Rust passes, 34 ignored, 132 journeys, 28 manifests and 7,069 exact checksums (community-120-f2823b0d-retry-01.log). SSH timeouts remain under investigation. |
| M6.10, M6.15, M7.06 Fleet inventory 121 | Verified locally | Store, console, contract workers and coordinator | 35 Enterprise tests, access, expiry, paging, restart, synthetic and real-server Chromium, formatting and strict Clippy (fleet-inventory-121-integrated-01.log). |
| M6.11, M7.16 Fleet refresh 120 | Verified locally | Schedule, recovery, CLI workers and coordinator | 31 Enterprise tests, supervised CLI repeat, strict Clippy and 1,000 logical identities including three delayed reconnects passed. See enterprise-integrated-120-01.log and fleet-redistribution-120-01.log. |
| M5.05 Local schema references 119 | Verified locally | Resolver, contract, journey workers and coordinator | 121 Hub tests, all 31 PostgreSQL cases, both connector modes, Chromium, and the pinned validator. See hub-refs-integrated-119-02.log, hub-refs-postgres-119-01.log, hub-refs-pinned-119-01.log. |
| M0.08 Integration 118 | Verified on runner | Coordinator | 5704b522: all ten jobs passed in GitHub run 50818396089. |
| M9.10 Community export 117 | Passed on retry | Coordinator | f68383ee: 950 Rust passes, 33 ignored, 131 offline journeys, 28 manifests and 7,065 checksums (community-117-f68383ee-retry-01.log). Initial endpoint timeout tracked in backlog. |
| M2.18, M4.04 Paired MCP queue 118 | Verified locally | Storage, tools, fixture workers and coordinator | Restart replay, changed registration refusal and withheld receipt recovered without another user message (paired-send-integrated-118-01.log and paired-send-policy-118-02.log). |
| M2.18, M4.04 Paired activity 117 | Verified locally | Rust, wire, integration workers and coordinator | 42 Rust tests, one ignored helper, three MCP journeys, Clippy and formatting passed (paired-activity-integrated-117-01.log). |
| M2.18, M4.04 Paired MCP 116 | Passed on retry; investigate | Rust, wire and MCP workers, coordinator | 144 storage cases, 38 wire/MCP tests and the in-flight denial passed. First full journey failed after replacement; four unchanged runs passed (paired-mcp-observe-116-02.log, paired-mcp-repeat-116-04.log). |
| M4.04, M4.10 Paired directory 115 | Verified locally | SDK, reader, browser workers and coordinator | Fixed routed workspace handshake, actual SDK pagination, multi-page directory with 35 agents, 62 focused tests, app types and Chromium (paired-directory-sdk-115-01.log and paired-directory-web-115-02.log). |
| M3.05, M4.04 Paired history 114 | Verified locally | Rust, reader, browser workers and coordinator | Exclusive cursors, filtered pages, stale history, navigation, preserved same-agent draft and grant cleanup. See paired-pages-rust-114-01.log and paired-pages-browser-114-02.log. |
| M0.08 Integration 113 | Verified on runner | Coordinator | 05241a33: all ten jobs passed in GitHub run 50811722430. |
| M9.10 Community export 113 | Verified locally | Coordinator | 0496c769: 938 Rust passes, 33 ignored, 130 offline journeys, 28 independent manifests and 7,062 identical checksums (community-113-0496c769.log). |
| M5.07, M5.16 Execution MCP 112/113 | Verified locally | Hub workers and coordinator | 140 Rust tests, all 30 isolated PostgreSQL cases, CLI and Chromium passed. See hub-execution-integrated-113-01.log and hub-execution-postgres-113-01.log. |
| M9.10 Community export 111 | Verified locally | Coordinator | 3d8b2fc6: 929 Rust passes, 32 ignored, 128 offline journeys, 28 independent manifests and 7,056 source checksums before and after (community-111-3d8b2fc6.log). |
| M0.08 Integration 109 | Verified on runner | Coordinator | ed81af4f: workflow 50805413663 and dependency graph 50805413713 both passed. |
| M4.04, M4.07 Paired prompt queue | Verified locally | Coordinator, device, UI and SDK workers | Interact queue, no interruption, device isolation, exact replay after both daemons restart, Observe refusal, CLI and Chromium passed (paired-queue-110-02.log, paired-queue-cli-111-01.log and paired-browser-111-01.log). |
| M1.08, M4.04 Route socket ownership | Verified locally | Wire worker and coordinator | Two owner sockets, cancellation, binary refusal and bounded channel admission (paired-route-wire-110-02.log and paired-queue-110-02.log). |
| M3.15, M4.04 Paired agent view | Verified in Chromium | Coordinator, UI and Chromium workers | Explicit open, select and clear remote history at desktop and 390 px widths, including grant loss (paired-browser-109-01.log). |
| M4.04, M4.07 Paired SDK reads | Verified locally | Coordinator, SDK, destination and fixture workers | Two real daemons and relay, synthetic provider. Lists, refresh, history, isolation, disable, re-pair, revoke, archived workspace refusal and no stale reuse passed (paired-destination-109-01.log and paired-sdk-release-108-01.log). |
| M5.05, M5.07 Inline prompt expressions | Verified locally | Coordinator, workflow and fixture workers | SQLite, 29 PostgreSQL cases, CLI replay and Chromium passed (hub-inline-106-01.log, hub-inline-postgres-106-01.log, hub-and-frames-107-01.log). |
| M2.11 Muse tool activity | Verified with fixtures | Provider worker and coordinator | Correlated foreground calls, orphan completion, private IDs, cancel, restart; see d6405f40 and hub-inline-106-01.log. |
| M0.08 Integration 104 | Verified on runner | Coordinator | All ten jobs at ded113f1 passed in GitHub run 50799773696. |
| M1.09, M4.04 Routed binary frames | Verified codec | Codec and fixture workers, coordinator | Both immutable source codecs matched including BOM, UTF-8, subviews, opaque bytes and limits (hub-and-frames-107-01.log). Binary channel forwarding remains open. |
| M9.03 Stability attempt 101 | Failed | Coordinator | Experimental 5a810927 and harness 09b7c8d0: all 20 workers missed turn deadlines. 146,181 confirmed turns accounted for, 7 pending, no integrity result. See host-101-24h-01.jsonl. |
| M9.10 Community export 104 | Verified locally | Coordinator | ded113f1: 914 Rust passes, 32 ignored, 127 offline journeys, 28 independent manifests and 7,040 exact checksums. See community-104-ded113f1.log. |
| M0.08 Integration 101 | Verified on runner | Coordinator | 3e649728: all ten jobs passed in 50794305076, and dependency graph submission 50794305180 passed. |
| M5.05, M5.07 Computed route selection | Verified locally | Coordinator, workflow and fixture workers | 112 local tests, 29 PostgreSQL cases, both connector journeys and Chromium. Cross-worker aliases, single-step selection and revoked candidates passed. See hub-computed-105-01.log, hub-computed-105-02.log and hub-computed-postgres-105-01.log. |
| M5.05, M5.07 Named workflow values | Verified locally | Coordinator, expression and fixture workers | 106 local Hub tests, 29 isolated PostgreSQL cases and CLI replay passed. Final JSON is absent on failure and receipt replay is inert. See hub-values-104-02.log and hub-values-postgres-104-01.log. |
| M2.07, M2.13 Claude interactive permissions | Verified with fixtures | Coordinator, transport, provider and journey workers | 82 Rust provider tests, CLI owner decisions, private questions, withdrawal and restart, job roster and Chromium permissions passed (claude-integrated-103-03.log). |
| M2.13, M3.08 Graphical questions | Verified locally | Coordinator, SDK, UI and fixture workers | Owner scope, live and snapshot redaction, protected refusal, explicit reveal and exactly one answer per turn at 1380/390 px passed (questions-rust-102-01.log, questions-web-102-02.log). |
| M5.05, M5.07 Conditional workflows | Verified locally | Coordinator and Hub workers | Schema 16, typed inputs, nested results and skipped steps. Both CLI journeys, Chromium, Clippy and all 27 isolated PostgreSQL cases passed (hub-conditions-100-01.log, hub-conditions-postgres-100-01.log). |
| M9.03 Checkpoint scheduling | Short comparison verified | Storage worker and coordinator | Both orders passed exact delivery and recovery. Candidate 10,316 and 9,684 turns vs default 9,574 and 7,710. See performance.md. Long-run evidence remains open. |
| M2.13 Muse interactive questions | Verified with fixtures | Provider worker and coordinator | 71 provider tests, native confirmation and refusal, CLI inspection and redaction, policy tests and strict Clippy. See 1939158f, b9303a44 and muse-integrated-100-01.log. |
| M5.05 Finite output routing | Verified locally | Routing worker and coordinator | Schema 17, 102 Hub tests, 28 isolated PostgreSQL cases, CLI model selection and granted worker replay. See hub-routes-101-02.log and hub-routes-postgres-101-01.log. |
| M2.11 Muse summaries | Verified with fixtures | Provider worker and coordinator | Public summaries stream once, stay separate from answers and resume after restart. See 8bea1624, b9303a44 and muse-integrated-100-01.log. |
| M9.10 Community export 99 | Verified on unchanged retry | Coordinator | 78b59362: 885 Rust passes, 29 ignored, 126 offline journeys, 28 independent manifests and 7,028 source checksums. See community-99-78b59362-retry-01.log. |
| M4.07 QR invitations | Verified with fixtures | Coordinator and mobile workers | Independent decoder read the CLI code and the rendered 1380/390 px app codes. One-use redemption, scanner mocks, copy and expiry checks passed (qr-decode-99-02.log). Physical devices remain. |
| M4.04, M4.07 Reviewed pairings | Verified locally | Coordinator, SDK and app workers | Owner review, cancellation, offline preview, peer confirmation, disabled and stale grant refusal, label and removal checks with a real relay. See paired-join-web-98-01.log and paired-join-policy-98-02.log. |
| M4.04 Registry budget | Verified locally | Registry worker and coordinator | Reserve observation overhead, enforce CLI and SDK writes and preflight before redemption. All 17 tests, owner policy and real daemon journeys passed (pair-registry-integrated-99-01.log). |
| M2.13 Codex policy evidence | Verified with fixtures | Provider worker and coordinator | 67 provider tests, current owner authority, both SDK policy journeys, and malformed, stale, network-only and unmatched callback cases passed (provider-identity-integrated-98-02.log). |
| M5.01, M5.07 Hub upgrade | Verified locally | Coordinator and storage worker | Version 14 leased and queued jobs survived the upgrade; newer schema refused. SQLite and all 26 isolated PostgreSQL cases passed (hub-upgrade-postgres-98-01.log). |
| M4.04, M4.07 Paired host connection test | Verified locally | Coordinator, registry and UI workers | Owner SDK and Chromium on an actual loopback relay: explicit checks, peer shutdown, stale IDs and revocation. See probe-web-96-02.log and probe-host-integrated-96-01.log. |
| M0.08 CI repair | Verified on runner | Coordinator and CI worker | At 235cdf7f all ten jobs passed (50785443692) after the fixture home and download fixes. Resolved dependency submission 50785443641 also passed. |
| M1.03 Buffered provider writes | Verified locally | Coordinator and storage workers | All 768 deltas across two turns matched live delivery and stored rows over a restart, with 88 vs 808 writer jobs. See stream-batch-integrated-92-01.log. |
| M9.10 Community export 92 | Verified locally | Coordinator | eea203a5: 865 Rust tests passed, 24 ignored, 125 offline journeys, 28 independent manifests and 7,015 source checksums. See community-92-eea203a5.log. |
| M5.05, M5.07 Structured step results | Verified with fixtures | Coordinator and Hub workers | Schema 15, ordered output substitution, native schema delivery, exact replay, missing or invalid results, redaction and restart. 109 tests and 25 isolated PostgreSQL cases. See hub-output-suite-95-03.log and hub-postgres-95-01.log. |
| M5.05, M5.07 Sequential jobs | Verified locally | Coordinator and Hub workers | 85 Hub tests, 24 isolated PostgreSQL cases, two CLI/connector journeys, browser and strict Clippy passed. See hub-integrated-94-01.log and hub-postgres-94-01.log. |
| M3.08 Browser permission decisions | Verified locally | Coordinator | Reproduced ACP Deny waiting indefinitely. After explicit acceptsMessage support, Deny, Allow once and Cancel reached the peer at desktop and phone widths. See permission-browser-candidate-90-01.log. |
| M4.10 ACP policy | Verified with fixtures | Provider worker | Synthetic native and MCP display names caused no automatic approval. Ask waited for a real decision. See permissions-contract-90-01.log. |
| M0.09 Expo module scripts | Merged on GitHub | Coordinator and dependency worker | Merged #72 as 46d3ca9d. Strict install, matcher, type checking, Chromium, packaged Linux desktop and profile recovery passed. Native target qualification remains. |
| M0.09 Native menu dependency | Blocked on upstream and native qualification | Menu dependency worker | Muda 0.15.3 still resolves GTK and GLib in the GPUI lock. Isolated newer Muda graph removes them. A core menu update needs macOS and Windows tests; no workaround merged. |
| M2.13, M4.10 Tool policies | Verified with fixtures | Coordinator and Rust workers | Exact Codex callbacks, inherited denial, permission revocation, password-turn isolation, schema 28 upgrade and restart passed. See policy-storage-89-02.log and policy-integrated-89-03.log. Provider-specific identities remain. |
| M9.10 Community export 86 | Verified locally | Coordinator | 84251015: 846 Rust tests passed, 24 ignored, 124 offline journeys, 28 manifests, 6,998 files. See community-86-84251015.log. |
| M4.04, M4.10 Paired host directory | Verified locally | Coordinator, registry, UI and SDK workers | CLI pairing, private grants, stale IDs, SDK edits and subscriptions, revocation and Chromium Devices passed. See paired-hosts-integrated-88-02.log. Remote routes remain separate. |
| M4.10 Background discovery and provider refresh | Verified locally | Coordinator and SDK workers | Default, scoped, live and restart behavior; refresh validation, policy errors, stale replies and same-socket heartbeat. Both SDKs on creation. See background-refresh-integrated-87-01.log. |
| M3.05 Oversized recovery | Verified locally | Client worker | A 4,203-row turn recovered in Chromium with cursor retained, more history available and a subsequent reply shown once across reload (e7babbad). |
| M4.10 Public SDK consumers | Verified locally | Coordinator and SDK workers | Five real-daemon journeys including whole turns, provider failures, terminal reconnect and final output. See sdk-consumers-86-01.log. Background and policy gaps tracked separately. |
| M4.06 Relay attachment and bounds | Verified locally | Coordinator and relay workers | 14 tests including routing, attachment recovery, stale control, budgets and frozen vectors; strict Clippy. See relay-routes-85-01.log. |
| M4.13 Queue and ancestry recovery | Verified with fixtures | Coordinator and migration worker | Invalid ancestry, UTF-16, queue metadata, interruption and scale passed in relay-migration-83-02.log. |
| M2.17 Terminal flags | Verified locally | Coordinator and lifecycle workers | Explicit stop with retained shells and restart with verified child and worker exit. Both SDKs, rejection paths and integration checks in cli-integrated-81-01.log. |
| M2.17 Onboarding listener | Verified locally | Coordinator and CLI worker | Loopback ports and numeric addresses, running and saved conflict refusal and unchanged existing settings. See cli-integrated-81-01.log. Unix socket paths remain. |
| M0.08 Local status contract | Verified on runner | Coordinator | The owner status contract failed at c759a21. Reproduced locally, fixed in f5601d55. All ten jobs passed in 50759746927 at e81e4601. |
| M9.10 Community export 78 | Verified locally on retry | Coordinator | c759a21, 819 Rust tests, 124 journeys, 28 manifests, 6,986 files. See community-78-c759a21-retry-01.log. Fixture now distinguishes registration and handshake failures. |
| M3.11, M9.02 Packaged terminal | Target open | Coordinator and benchmark workers | Two runs showed an earlier DOM change and worse pixel timing. Rejected 4dc12196. See terminal-paired-85-{01,02}.log and performance.md. |
| M1.05 Terminal reservation | Verified locally | Coordinator | Changed registration, lost confirmation, shell and service shutdown, both SDKs and Chromium passed in terminal-race-integrated-80-01.log. |
| M2.17 Bulk agent removal | Verified locally | Coordinator and CLI worker | Exact saved selection, substitution and wrong-host refusal, active work, partial outcomes, restart replay. See cli-integrated-81-01.log. Bounded to 100 targets. |
| M2.16 Codex usage | Verified with fixtures | Usage worker and coordinator | 43 Rust tests and CLI journey. See codex-native-usage-rust-80.log. Explicit token only. Live deployment pending. |
| M5.14 Custom calendar | Verified locally | Hub worker | 79 Rust tests and real Chromium at 1100 and 390 pixels (48754ba7). PostgreSQL and live operations remain. |
| M1.05, M3.18 Graphical restart | Verified locally | Coordinator and lifecycle workers | Background owner only. Both SDKs, fresh credential, lock and invalid-config refusal, retained shell and Chromium reconnect passed in restart-integrated-75-01.log and inline-web-75-01.log. |
| M3.05, M3.06 Streaming Markdown | Verified locally | Coordinator and client workers | 273 timeline/Markdown tests, Node-API/Wasm, mid-turn and completed Chromium reloads, ACP turns and code fences passed in inline-unit-75-01.log, inline-web-75-01.log and inline-reload-75-01.log. Native device and scroll targets remain open. |
| M0.08 Hub CI | Verified on runner | Coordinator | Reproduced all 10 failures in 50748164686 with umask 022. Fixed in a128928. Core and Community both passed at 317d3f0 in 50750733993. |
| M9.10 Community export 75 | Verified locally | Coordinator | 317d3f0: 811 Rust tests (24 ignored), 122 offline journeys, 28 manifests and 6,981 source checksums. See community-75-317d3f0.log. |
| M1.05, M2.03 Terminal teardown | Verified locally | Coordinator and terminal workers | Linux background supervisor, both SDKs, Chromium, real PTYs, service shutdown, abandoned reservation, unknown worker, missing scope, lost confirmation across restart. See terminal-worker-76-02.log, terminal-expiry-77-01.log and terminal-recovery-77-01.log. |
| M0.09 Patch group 74 | Integrated locally | Coordinator | 3e1ab4d: strict install, 102 relay tests (one skipped), 476 client tests, typecheck, browser and GPUI lock resolution. See deps-74-77-{check,gpui}-01.log. Verify combined main on runner. |
| M0.09, M3.11 Terminal search 73 | Integrated locally | Coordinator and renderer worker | a7238db and 0c477ff: one xterm runtime, 52 browser tests, 90 unit tests, 10 desktop tests and the PTY activity journey. See xterm-78-qualify-01.log and xterm-78-browser-03.log. |
| M9.10 Community export 73 | Verified locally | Coordinator | At a24a943: 806 Rust tests passed (24 ignored), 121 offline journeys, 28 manifests, 6,975 checksums. See community-73-a24a943.log. |
| M0.08 Integrated CI | Verified on runner | Coordinator | All ten jobs passed at 00c8917 in run 50743112287. Hub controls pushed to main at 84125c2. |
| M2.20, M3.10 Forge reads | Verified locally | Coordinator and forge workers | Both SDKs, six reads, manual refresh, live revocation, configuration changes and control replies on a delayed read passed. See forge-wire-42-02.log. |
| M2.20, M3.10 Pull request controls | Verified locally | Coordinator, adapter and fixture workers | Synthetic GitHub create, merge and both auto-merge routes passed both pinned SDKs, policy revocation and replay (forge-integrated-44-01.log). Live service qualification pending. |
| M1.03, M4.13 Forge receipts | Verified locally | Coordinator | Schema 24 to 25 upgrade and pre-upgrade rollback passed in forge-merge-43-01.log. The staged importer and all nine import cases passed in migration-forge-44-02.log. |
| M3.10 Local checkout merges | Verified locally | Coordinator and Git workers | Policy checks on both roots, conflicts, ordinary/squash merges and both SDK replays passed (merge-integrated-45-01.log). |
| M3.10 Discard changes | Verified locally | Coordinator and Git workers | Both SDKs, full workspace suite, per-file policy, recovery and restart replay passed in discard-integrated-46-01.log. |
| M3.10 Remote Git | Verified locally | Coordinator and transport worker | Exact push and fast-forward pull, trust checks, divergence, lost acknowledgment and two SDKs passed in remote-journey-47-01.log. |
| M3.10 Checkout status | Verified locally | Coordinator and status worker | Both pinned SDKs, stored base, tracked and missing upstreams, off-socket reads and graphical contract passed in checkout-facts-48-02.log and checkout-legacy-48-03.log. |
| M2.02 Legacy worktrees | Verified locally | Coordinator and workers | Actual local Git create, scoped list, archive and restart replay passed with both SDKs. See legacy-pinned-51-06.log. HTTPS change requests have separate coverage; destructive options remain. |
| M2.05 Agent resume | Verified locally | Coordinator and runtime worker | Saved resume and cancellation passed both SDKs, retained queues, restart and policy checks. See legacy-combined-51-04.log and legacy-pinned-51-06.log. |
| M9.03 Writer diagnostics | Verified locally | Coordinator and stability worker | b9c2f964: 3,380 turns, 834 same-epoch and 40 restart replays with integrity, split SQL and commit timings. See host-97-rehearsal-01.log. |
| M9.03 Stability attempt 97 | Failed qualification | Coordinator | b9c2f964: 32,528 confirmed turns present, 19 extra, 19 timeouts before restart. Clean integrity, empty queue. Two serial SQLite commits took 13.379 s and 5.231 s. See host-97-24h-01.jsonl. |
| M9.03 Stability attempt 92 | Failed qualification | Coordinator and stability worker | eea203a5: 24,140 turns matched; all 20 workers timed out after one 27.281 s writer job. 19 pending and 1 extra provider record. Improve post-stop integrity evidence and isolate the writer cause. See host-92-24h-01.jsonl. |
| M9.10 Community export 72 | Verified locally | Coordinator | At 739ad11: 788 Rust tests (24 ignored), 115 journeys and 6,952 checksums on unchanged retry. |
| M9.10 Community export 71 | Verified locally | Coordinator | At 8c512ee: 784 Rust tests (24 ignored), 113 journeys, 28 independent manifests, 6,947 exact checksums. |
| M0.08 Runner permissions | Verified on runner | Coordinator | Core and Community passed at 739ad11 (50740239423) after two skills fixtures failed in 50736905269. All 100 daemon tests passed locally under umask 022. |
| M1.02, M3.18 Graphical daemon settings | Verified locally | Coordinator and test worker | Both SDKs, two owner windows, private projections, disabled providers, conflicting edits, live idle cleanup and delayed catalog reads passed. See settings-integrated-66-02.log and daemon-catalog-race-67-01.log. |
| M2.05, M3.18 Provider background work | Verified locally | Coordinator and provider, fixture and browser workers | Synthetic Claude and OMP rosters, stable IDs, both SDKs, cancellations, explicit clears and read-only Chromium passed. See native-journey-67-03.log and native-browser-67-01.log. |
| M1.05 Foreground graphical shutdown | Verified locally | Coordinator, lifecycle and fixture workers | Both clients acknowledged local owner shutdown preserving terminals; unsupervised restart and closing terminals refused. See shutdown-integrated-67-01.log. |
| M3.12 Close other tabs | Verified locally | Coordinator and lifecycle, fixture and browser workers | Chromium cancel, confirm and restart, both SDKs, mixed selection, real terminal and individual policy checks passed. See bulk-close-integrated-68-02.log and bulk-policy-68-01.log. |
| M5.03, M5.04 Hub owner controls | Verified locally | Coordinator and connector, test and browser workers | Both SDKs and Chromium: reviewed enrollment and revocation. Pilsner extension: exact workspace approval, real Hub, stale connector refusal, delayed archive and restart. See hub-grant-{integrated,archive,browser}-71-01.log. |
| M0.09 Client dependencies | Verified on runner | Coordinator and client workers | The EAS project generator passed with ts-deepmerge 8 and strict installation. GitHub cleared #75 at bacdde0. See ts-deepmerge-62-consumer.log. |
| M2.15 Native child threads | Verified locally | Coordinator, provider, storage and browser workers | Live updates and paging on both SDKs, Chromium, revocation and restart passed. See children-visible-52-04.log, children-live-52-05.log and provider-children-browser-52.log. |
| M1.03, M4.13 Child storage | Verified locally | Coordinator and storage worker | Schema 25 to 26, old-binary snapshot restore and nine importer cases passed in children-visible-52-04.log. |
| M2.15 Child completion | Verified locally | Provider worker | Verified suffix-only completion, UTF-8 boundaries, duplicate and stale message rejection. All 62 tests passed (provider-child-text-54-final.log). |
| M2.02 PR worktrees | Verified locally | Workspace worker and coordinator | Exact HTTPS origin, held setup, changed-ref replay and policy denial passed (background-integrated-55-02.log). Live origins remain. |
| M1.03, M9.03 WAL scheduling | In progress | Runtime worker and coordinator | Reuse-only completed 7.4% fewer turns and sampled 91.5 MB peak WAL versus 10.6 MB. The checkpoint worker now pauses for 25 ms under WAL pressure instead of busy-spinning; the focused daemon test and strict Clippy pass. Neither run triggered a foreground trim, and the long stability gate remains open. See performance.md. |
| M9.10 Community export 67 | Verified locally | Coordinator | 749 Rust tests passed (24 ignored), 101 offline journeys and 6,887 source checksums passed at 110ed26. |
| M4.02 Heartbeat inventory | Verified locally | Coordinator and automation workers | Automation v5 activation identity, 28 store tests, two SDKs, replay, read-only watch access and restart. See background-summaries-55-03.log and tests/mcp_watches_journey.py. |
| M3.07, M4.02 Heartbeat track | Verified locally | Coordinator and client worker | Chromium confirmed immediate visibility and removal, reload and prompt-free automatic lists. Workspace counts, archive exclusion and idle status passed (integrated-host-56-01.log). |
| M0.08, M9.06 Package images | Verified on runner | Coordinator | Run 50723105452 at 0cb9bfc passed the full package job after 0b68a42 fixed offline minimal-image toolchain selection. |
| M3.07 Heartbeat sidebar synchronization | Verified on runner | Coordinator | Chromium passed explicit live zero-count and fresh reload assertions locally and in run 50728479796. |
| M9.10 Export 70 | Verified locally and on runner | Coordinator | b952676 passed 776 Rust tests, 110 offline journeys, 28 manifests and 6,925 checksums. Both prior regressions passed. See community-70-b952676.log and GitHub run 50732575142. |
| M4.07 Owner pairing invitations | Verified locally | Coordinator, relay and client workers | Both SDKs, desktop ticket, disabled relay, explicit copy, browser privacy, read-only redemption and replay rejection passed in host-integrated-63-01.log and browser-integrated-63-01.log. |
| M1.06 Graphical password management | Verified locally | Coordinator and fixture worker | Both SDKs, CLI, two Chromium owner windows, revocation and restart passed (password-59-03.log, owner-browser-59-02.log). Unix loopback only. |
| M1.10 Graphical creation recovery | Verified locally | Coordinator, storage and fixture workers | Both SDKs, disconnect, cancellation of setup by crash, launch failure, restart and pre-27 nested retries passed (host-integrated-63-01.log). |
| M5.03 Graphical Hub status and disconnect | Verified locally | Hub worker and coordinator | Both SDKs, synthetic stale and failed responses and Chromium owner review passed. See hub-disconnect-integrated-64-01.log and hub-ui-64-01.log. |
| M4.11 General tunnel exposure | Verified locally | Tunnel, fixture workers and coordinator | Exact approved profile, owner scope, both codecs, physical subscriptions, lifecycle, reload and stale close passed in exposure-integrated-64-01.log. Synthetic foreground process only. |
| M4.03 Bundled orchestration skills | Verified locally | Filesystem, contract workers and coordinator | Both SDKs, isolated provider directories, drift, partial writes, owner confirmation and Chromium passed; see skills-integrated-64-01.log and skills-browser-64-02.log. |
| M0.09 Compatible client patches | Verified locally | Dependency worker and coordinator | 21417c4 passed strict offline install, 476 client tests, web export, Pilsner desktop bridge and native/Wasm consistency. See patches-integrated-64-01.log. |
| M2.01 Project codecs | Verified locally | Project worker and coordinator | f0731ec exercised suggestions, search, clone and removal against both SDKs. Synthetic GitHub and provider fixtures only. |
| M2.05 Agent import and deletion codecs | Verified locally | Session worker and coordinator | Both SDKs, native handle storage, refusal, same-request replay and sequenced removal passed in agent-import-65-sdk-03.log and agent-delete-65-sdk-03.log. |
| M3.09 External editors | Verified locally | Editor worker and coordinator | Both codecs passed Linux owner and desktop ticket access, rejection of unsafe paths, revocation and a synthetic executable (integrated-host-59-04.log). Native launch and reveal remain. |
| M2.19 Tunnel profile discovery | Verified locally | Coordinator | Both SDKs list only running, approved services and omit unrelated profiles, commands and paths. See tunnel-59-03.log. |
| M2.19 Service tunnel controls | Verified locally | Workspace and fixture workers | Discovery, open, close, stale close replay, manual separation and service stop passed (tunnel-59-03.log). Linux synthetic forwarding only. |
| M2.12 Upload retention | Verified locally | Coordinator | Stopped-home lock, live and backup references, aggregate dry runs, explicit pruning, malformed snapshots and repeat verified. See upload-retention-27-02.log. |
| M2.11, M2.16 Muse Code | Verified locally | Coordinator and provider, catalog and usage workers | Native MSP opt-in, model discovery, effort, text, resume, duplicate prevention and synthetic quota reports. See native-muse-28-01.log and muse-cli-28-01.log. Interactive permissions and live qualification remain. |
| M2.08, M2.11 Bundled ACP adapters | Verified locally | Coordinator, runtime and catalog workers | Hoplite workspace-scoped discovery and progress, Antigravity skills, per-model effort and terminal errors passed synthetic peers and CLI/graphical checks. |
| M2.16 Antigravity usage | Verified locally | Usage worker and coordinator | Only one named manual refresh starts the configured executable. No discovery or inherited sign-in. Timeout, output, diagnostics and cache covered by native-provider-wire-30-01.log and Rust tests. |
| M2.11, M2.16 Muse activity | Verified locally | Coordinator and provider worker | Merged token and context totals, redacted tools, graphical and CLI timeline across restart. See native-provider-wire-30-01.log. |
| M2.11, M2.13 Muse approvals | Verified locally | Coordinator and runtime worker | One-use actions, stage rollover, rejection, permission scope and history redaction. See muse-permit-host-32-01.log. |
| M2.11, M2.12 Muse images | Verified locally | Image worker and coordinator | Mixed image turn, image-only resume, early SVG rejection and private history passed. See native-images-31-01.log. |
| M2.08, M2.11 Goose and Hermes | Verified locally | Coordinator and provider workers | Opt-in model namespaces, provider-first selection, restart and legacy Hermes modes passed. See bundled-final-33-01.log. |
| M3.09 Explorer folders | Verified locally | Coordinator and workspace workers | Linux graphical copy, nonempty deletion, collision handling and active/archived nested workspace protection passed. See explorer-wire-34-01.log. |
| M3.09 Browser downloads | Verified locally | Coordinator and workspace workers | Both pins, HTTP origin, identity, password and scoped policy revocation passed. See browser-download-35-01.log and download-policy-36-01.log. |
| M3.09 File subscriptions | Verified locally | Coordinator and file watch worker | Two-socket ownership, same-ID typed release, deletion and recreation passed. See subscription-live-36-01.log. |
| M3.10 Diff subscriptions | Verified locally | Coordinator and diff worker | Both pinned SDKs negotiated the binary stream and passed legacy and modern changes, empty files and release. See workspace-wire-36-01.log. |
| M3.10 Commit history | Verified locally | Coordinator and history workers | Both SDKs loaded base/local/pushed groups, rename and first-parent patches. Independent journey and native tests passed. See checkout-history-37-01.log. |
| M3.10 Git stash | Verified locally | Coordinator and Git workers | Both SDKs, native and untracked changes, conflicts, scoped denial and durable replay passed. See checkout-stash-38-01.log and stash-replay-38-01.log. |
| M3.09 Large session transfers | Verified locally | Coordinator and client workers | Both pinned SDKs, legacy negotiation, 9/10 MiB concurrent transfers, revisions, disconnect and truncation recovery passed. See large-transfer-39-01.log and large-transfer-negotiation-39-01.log. |
| M3.10 Branch controls | Verified locally | Coordinator and Git workers | Both pinned SDKs passed rename, refresh and base selection. Restart preserved classification and replay left a later branch intact. See branch-wire-41-02.log and branch-replay-41-01.log. |
| M3.09 Folder identity | Verified locally | Coordinator and filesystem workers | CI 49945771831 reproduced a same-size edit missed during deletion. Content guards passed 306 integrated Rust tests, the explorer journey, and runner core and Community jobs in 50706326770. |
| M9.10 Community export | Verified locally | Coordinator | Export 66 at d97faf6 passed 710 Rust tests, all 95 journeys and 6,854 checksums. Repeat after local checkout integration. |
| M2.16 Provider wire contracts | Verified locally | Coordinator and catalog worker | Real catalog and usage responses passed both pinned schemas with synthetic sources. See subscription-live-36-01.log. |
| M9.06 Managed image | Verified on runner | Coordinator | GitHub run 49945771831 passed packages with the signed runtime layers. |
| M0.08, M9.10 Download qualification | Verified on runner | Coordinator | Run 50706326770 passed core, Community, browser and packaging after the content guard and missing Docker image recovery. |
| M5.05 Composed Hub routes | Verified locally | Hub worker and coordinator | SQLite and all 21 isolated PostgreSQL cases passed, including grants, exact pairs and replay. CLI and connector passed hub-compose-cli-32-01.log. |
| M0.08, M9.10 Isolated fixture deadlines | Verified locally | Coordinator | Export 62 at 05e3ee9 passed 664 Rust tests, 86 journeys and 6,818 checksums. |
| M1.06, M2.17 Daemon password | Verified locally | Coordinator | Hidden PTY, rotation, restart, file replacement, cancellation and competing edits passed. Unix only. See password-conflict-usage-23-01.log. |
| M2.08 ACP effort selector | Verified locally | Coordinator | Discover and set the advertised level while preserving older toggle requests. See daemon-password-integration-23-02.log. |
| M2.16 MiniMax quota | Verified locally | Coordinator | Consumed counters, missing plan and output redaction passed synthetic native fixtures and CLI checks. |
| M2.08 Typed ACP settings | Verified locally | Coordinator | Owner profile, fresh launch, resume and fail-before-prompt checks passed. See owner-settings-usage-25-01.log. |
| M2.16 Oh My Pi and Amp | Verified locally | Coordinator | Period, tier and fallback balance mapping passed with credential-free reports; no live accounts. |
| M2.17 Local onboarding | Verified locally | Coordinator | Fresh private home, dynamic loopback listener, reuse, preserved settings and refusal of unsafe starts. Unix implementation, Linux fixtures. |
| M2.16 OpenCode Go and OpenRouter | Verified locally | Coordinator | Fractional usage, fallback and separate credit and key projections passed with synthetic responses. |
| M4.01 Manual Git schedules | Verified locally | Coordinator | Late receipt and restart replay retained a single invocation. See onboarding-schedule-25-01.log. |
| M9.10 Community export | Verified locally | Coordinator | Export 59 at 72a3bb1 passed 622 Rust tests, 81 offline journeys and 6,794 source checksums. |
| M0.08 GitHub Actions | Verified on runner | Coordinator | All ten jobs passed in runs 50706326770 at 242b6b9 and 50709665874 at 4a61e2b. Verify the new client job on the next push. |
| M2.17 Single-agent deletion | Verified locally | Coordinator | Local owner grants, live and replayed removal, heartbeat references, queued/active work and operation keys. See delete-receipts-26-01.log. |
| M2.14 Codex history | Verified locally | Coordinator | Up to six public summaries with ordered IDs and part boundaries. Concurrent import and divergent reload passed, history-journeys-24-01.log. |
| M2.14, M3.07 Shared checkout selection | Verified locally | Coordinator | A third session attached to the selected one of two workspaces with matching directories in Chrome. See workspace-scope-chrome-24-01.log. |
| M2.08, M2.11 fx model selection | Verified locally | Coordinator | Bundled fx discovery and launch select the same model control. Synthetic ACP only. |
| M2.17 Terminal hooks | Verified locally | Coordinator | Linux PTY hook activity passed for Claude, Codex and OpenCode. See daemon-password-integration-23-01.log. |
| M4.07 Pair command | Verified locally | Coordinator | Local owner invitation and encrypted redemption passed. Paseo device URL interoperability remains. |
| M8.09 Site usability | Verified | Coordinator | Search, nested navigation, responsive code controls, and contact navigation passed at five widths. See site-browser-16d.log, site-matrix-16.log and site-integrated-billing-16.log. |
| M8.09 Contact delivery | Verified | Coordinator / owner | Production 08: owner confirmed a real submission arrived in the Microsoft 365 shared inbox. D1 showed one saved, one sent, zero queued and zero uncertain. |
| M8.09 GA4 | Verified locally | Coordinator | Production container present exactly once on 56 HTML files. Real container generated a single intercepted page view per tested page, including the form. Owner-side Analytics reporting is separate. |
| M4.04 Host metadata | Verified locally | Coordinator | Durable metadata, disable, enable, removal and MCP status passed on an encrypted loopback link. Remote and native host qualification remain. |
| M4.04 Host registration | Verified locally | Coordinator | One-time invitation, metadata, duplicate refusal, competing processes, and lock release on process exit passed. No automatic connection replacement. |
| M2.14 Native history | Verified locally | Coordinator | Reload compares ordered public summary parts and rejects changed native IDs, content or part boundaries. Tool-rich histories remain. |
| M2.14, M2.17 Session import | Verified locally | Coordinator | Codex attachment, restart replay, private failure handling, workspace matching and policy refusal passed. See codex-import-redaction-02.log and the policy test in codex-import-final-01.log. |
| M2.14 Session discovery | Verified locally | Coordinator | Scoped and host-wide Codex selection, search, exact checkout, no previews and reload passed in Chrome. Host-wide mode omits ambiguous directories. |
| M2.14 New workspace import | Verified locally | Coordinator | CLI, graphical request, Chrome, authorization, rollback and concurrent retry passed for active registered project roots. See project-removal-integration-22-02.log. |
| M2.16 Cursor and Copilot usage | Verified locally | Coordinator | Explicit host token variables, quota and spend, refusal of redirects and rejected credentials passed with loopback fixtures. Live vendor accounts remain. |
| M2.01 Project removal | Verified locally | Coordinator | Empty registrations only. CLI, live removal, reconnect, delayed snapshot, changed authorization and file preservation passed. Upstream multi-workspace teardown remains. |
| M1.03 Host database v24 | Verified locally | Coordinator | Indexed historical session lookup, imported database, backup and v23 rollback passed. See session-upgrade-24-01.log. |
| M5.16 CLI guidance | Verified locally | Coordinator | Origin resolution, credential help, errors and progress passed the CLI fixture. No live account used. |
| M3.12 GPUI isolation | Verified locally | Coordinator | 48 tests and the production bundle passed. 17 native driver checks skipped. Verify actual native windows and installed packages. |
| M2.08 ACP reopening | Verified locally | Coordinator | Load and resume negotiation, invalid acknowledgments and setup replay passed with a synthetic peer. Late replay and vendor behavior remain. |
| M2.16 Claude usage | Verified locally | Coordinator | Legacy and scoped windows, separate model and surface limits, zero and missing values, and extra spend passed fixture tests. Live refresh remains open. |
| M8.09 CLI guides | Verified | Coordinator | Structured output, isolated runs, per-agent variables and keyed retry examples are searchable and live. |
| M5.05 Project routing | Verified locally | Coordinator | Finite environment and named-agent choices passed on SQLite and PostgreSQL, including grant changes and replay. General expressions remain. |
| M5.05 Manual project inputs | Pending | Coordinator | Project discovery, revision-pinned answers, standalone shadowing, dispatch-only fallback, cancellation and replay passed locally. Check live services. |
| M2.01, M2.17 Project clone | Pending | Coordinator | Linux CLI, wire, Chromium, policy denial, disconnect, graceful shutdown and replay passed using local Git. Verify live GitHub, more remotes and native platforms. |
| M2.01, M2.20 Repository picker | Pending | Coordinator | Recent repositories, search, SSH selection, private ranking and denial passed on Linux with synthetic gh. Qualify a live test account and native clients. |
| M2.05, M2.17 Agent reload | Pending | Coordinator | Scoped CLI, interruption, held queue, concurrent graphical recovery and plain text Codex suffix passed. Qualify native accounts, tool-rich and other provider histories. |
| M2.17 Agent run | Pending | Coordinator | Scoped placement, output formats, labels, isolated workspace recipes, structured responses, per-agent environment and keyed replay passed locally. Verify real providers and native platforms. |
| M2.20 Watch storage | Verified locally | Coordinator | Durable writes retain the guard after caller cancellation. Linux journey, restart, unsubscribe, cancellation test and strict Clippy passed. |
| M5.16 Hub CLI | Pending | Coordinator | Local sign-in, interactive runs, guided mode selection, exact connector grants and restart passed. Qualify native providers, legacy workflows and live services. |
| M5.03, M5.04 Hub enrollment | Pending | Coordinator | One-use tokens, permission revisions, job interruption, stale connector exit and lost replies passed on Linux. Qualify remote targets, upstream daemon socket and other OS credential stores. |
| M5.05 Public API | Pending | Coordinator | Project model, mode and thinking choices passed across revisions, restart and dispatch on SQLite and PostgreSQL. Provider-backed resource discovery remains open. |
| M3.11, M9.02 Terminal response | Pending | Coordinator | Loaded browser DOM p95 33.9 ms and instrumented repeat 33.1 ms; all 2,020 deltas preserved on each. Qualify installed desktop presentation. |
| M9.12 App branding | Pending | Coordinator | Approved glass assets passed 27 client checks and deterministic regeneration. Check native Windows/macOS packaging and Xcode compilation. |
| M3.11 Terminal attention | Pending | Coordinator | Linux controlled PTYs and surviving worker passed. Verify installed provider hooks, other native platforms and OS notifications. |
| M0.09 Dependency remediation | Active | Coordinator | GitHub alert #268 (GLib in the opt-in GPUI renderer) is dismissed as `not_used`; alert #293 (RSA via OpenID Connect) remains open because GitHub reports no patched upstream release. Open Expo updates #40, #41 and #71 still require coordinated native qualification. Evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/dependabot-alert-268-dismissed-20261224.json`. |
| M3.18 Project icons | Pending | Coordinator | Automatic revision, cached absence, paired bytes, custom priority and restart passed. Verify larger trees, mobile UI and remaining formats. |
| M2.01 Graphical project registration | Pending | Coordinator | Exact roots, concurrent registration, Git initialization, pasted GitHub URL and policy replay passed. Desktop folder dialog, other platforms and live qualification remain. |
| M2.19, M3.18 Project settings | Pending | Coordinator | Linux Chromium and Rust checks passed. Verify mobile and other native platforms. |
| M2.01 Project suggestions | Pending | Coordinator | Opt-in Unix Codex snapshot passed. Other providers, native catalogs and non-Unix hosts remain open. |
| M0.09 Expo 58 | Pending | Coordinator | Isolated source commit ce7ed3b, dependency patch and 378 passing tests; web export and Chrome passed. Qualify Gradle, Xcode, picker recovery and device gestures before adoption. |
| M4.13 Large host import | Pending | Coordinator | Forced-interruption fixture passed. Qualify supported native handles and additional source formats. |
| M4.05 SSH command parity | Pending | Coordinator | Test the negotiated terminal extension and live log follow on a real remote account before claiming OpenSSH interoperability. |
| M0.09 Private dependency scope | Pending | Coordinator | Monitor the remaining OpenID Connect parent for RSA 0.10 support and qualify on the management identity suite. |
| M1.13, M4.14 Worktree recovery | Pending | Coordinator | Automatic relocation remains unsupported. Qualify explicit rebinding and moved repositories on native platforms before allowing it. |
| M3.08 Draft recovery | Pending | Coordinator | Packaged Linux draft and separate profile checks passed. Qualify concurrent edits, storage faults, mobile and additional native platforms. |
| M1.09, M4.10 Rust transport | Pending | Coordinator | Qualify desktop terminal rendering under concurrent agent streams. The SSH terminal extension requires peer negotiation. |
| M2.17 Agent update and logs | Pending | Coordinator | Qualify native thinking changes and log projections on vendor accounts. |
| M1.02, M1.05 Daemon configuration | Pending | Coordinator | Non-Unix config edits, dynamic listener replacement and alternate-interface lifecycle control require qualification. |
| M1.05, M2.17 Daemon lifecycle | Pending | Coordinator | Forced cleanup, terminal options and remote restart remain unavailable. Pinned status passed in bae53c3. |
| M2.19 Worktree setup | Pending | Coordinator | Qualify native platforms and change-request approval. Owner trust, policy, one-shot execution, recovery and progress passed. |
| M2.16 Provider usage | Pending | Coordinator | Qualify Z.ai and other quota sources on separately provisioned vendor accounts. No access to user sessions. |
| M0.09 Editor dependencies | Pending | Coordinator | Native editor and platform-level qualification. All 22 CodeMirror/Lezer updates and the shared state check passed. |
| M1.10, M2.17 Agent send and wait | Pending | Coordinator | Verify on external providers. Synthetic queue, SSH, supervision and recovery fixtures passed. |
| M2.15, M2.17 Parent links | Pending | Coordinator | Qualify provider-managed child histories and cross-host workflows in addition to local MCP attribution. |
| M2.17 Agent lifecycle | Pending | Coordinator | Verify names and real provider interruption. Additional requests racing an archive must remain recoverable. |
| M2.02, M2.17 Worktree commands | Pending | Coordinator | Live forge qualification and recovery after interrupted project setup. Archive keeps dirty files; forced removal is unavailable. |
| M5.14 Hub calendars | Pending | Coordinator | Qualify additional calendar times and advanced preset authoring; existing YAML editing remains available. |
| M5.05, M5.06 Hub trigger API | Pending | Coordinator | Atomic bundles, included prompts, idle deadlines, ordered steps, named values, conditions and finite routing passed local checks. Complete provider catalog synchronization and live validation. |
| M3.02, M3.12 Desktop | Pending | Coordinator | Linux launch, draft recovery and live daemon restart passed. Qualify native sandboxed installers and fault recovery on other platforms. |
| M4.13 Client import | Blocked | Coordinator | Neither pinned release exposes a supported draft or layout export. Keep both stores intact and define a verified export path before import. |
| Operations: Hermes | Deferred | Owner | Provision bot access on a separate machine when requested. No agent or Send As grant is currently required. |
| M8.09 Website | Live | Coordinator | Production 08: 55 pages and 13 assets matched on both domains. LAN preview 16 verified on port 47862. No public mailbox addresses or mail links. |
| M8.09 Operations guides | Verified | Coordinator | Four guides, linked breadcrumbs, mobile column switching, prompt copy/fallback and the branded social preview shipped in production 05. |
| M5.14 Calendar presets | Verified locally | Coordinator | Minute and hour previews, DST gaps and folds, interval phase and saved schedule review passed 18 Rust tests and Chromium. |
| M2.16 Grok and Kimi usage | Pending | Coordinator | Native Grok and Kimi transport passed offline. Qualify with separate accounts. Kimi CLI discovery and automatic renewal are not implemented. |
| M2.17 Run isolation and output | Verified locally | Coordinator | Native Codex schema forwarding, private queue migration, bounded retries, interrupted waiting and replay after unrelated messages passed locally. Verify vendor-specific schema support on dedicated accounts. |
| M2.13, M2.17 Permission options | Pending | Coordinator | Qualify live vendors and additional providers. Verify interactive Claude on supported installed versions. |
| M8.12 Payment qualification | Deferred | Owner / coordinator | Use Stripe test mode only when the purchasing flow needs it; no production charges. |

## Recently verified

- M9.10: Community export 50 at 92c07b1 passed 542 Rust tests (22 ignored), all 68 offline journeys and pre/post checksum validation in community-50-92c07b1.log.

- M2.16, M2.17, M5.14: merged native Grok reports, Kimi duration labels, model display rules and subdaily and saved schedule review. 132 tests passed, 20 ignored and all three real-binary CLI journeys passed in agent-run-hub-usage-01.log.

- M8.09: production 05 passed 49 routes in Chromium, Firefox and WebKit at five widths, plus the separate 51-route service check. See site-live-05-both.log, site-build-12.log, site-matrix-12.log and site-integrated-billing-12.log.

- M8.09: site-live-04.log, site-preflight-04.log, site-build-10.log and site-preview-10-lan.log cover production metadata, deployment, Chromium across five widths and LAN routing.

- M5.05, M5.07, M5.16: schema 12 installed one shared project revision for multiple workflows. SQLite upgrade, atomic rejection, independent routing and restart passed. See evidence/hub-multifile-02.log, evidence/hub-multifile-activity-01.log and evidence/hub-multifile-postgres-01.log.
- M5.07: schema 11 and the polling connector enforce opted-in idle deadlines. The Hub and connector passed 71 Rust tests, the project journey, browser checks and 19 PostgreSQL cases. See evidence/hub-idle-cleanup-01.log, evidence/hub-idle-details-01.log and evidence/hub-idle-postgres-02.log.
- M5.05: project provider settings, revision isolation, three SQLite contracts, real connector delivery and 18 PostgreSQL tests passed. See evidence/hub-bundle-options-01.log and evidence/hub-bundle-options-postgres-01.log.
- M5.07, M5.16: 40 Rust tests and four journeys passed with exact mode and thinking grants. See evidence/hub-runtime-controls-01.log and evidence/hub-runtime-controls-02.log.
- M5.16: a dropped response left exactly one POST. Explicit retry recovered the original receipt. See evidence/hub-run-retry-01.log and evidence/hub-run-retry-02.log.
- M0.08: CI 49739943090 passed 10/10 at 5ee7e42, including the cross-browser-capable website test in its default Chromium configuration.
- M5.16: guided Hub sign-in and setup passed 34 CLI tests, five Linux journeys and strict Clippy. See evidence/hub-onboarding-integrated-01.log and evidence/hub-onboarding-integrated-02.log.
- M9.10: export 40 at 5ee7e42 passed independently in evidence/community-40-5ee7e42.log.
- M5.16: the local Hub and CLI passed 95 Rust tests and four journeys, including cancelling a run and replacing a trigger during input. See evidence/hub-run-integrated-02.log and evidence/hub-run-integrated-03.log.
- M5.16: matched logout at `6188034` and interactive GitHub trigger setup passed. See evidence/hub-logout-matched-02.log and evidence/hub-init-integrated-02.log.
- M8.09: LAN verification matched the preview bytes, exercised the demo and checked mobile code scrolling. See evidence/site-matrix-05-lan.log and evidence/site-preview-test-05-01.log.

- M5.03, M5.16 `293a5b0`: 90 local tests, 17 PostgreSQL tests and four real-binary Hub journeys passed. See evidence/hub-worker-integrated-03.log, evidence/hub-worker-control-pg-01.log and evidence/hub-worker-authorization-03.log.
- M3.11, M9.02 `680e554`, `21a5c37`: two 300-key browser samples with verified output. See [performance](performance.md).

- M5.02, M5.16 `70e7752`, `03336eb`: 80 local CLI and Hub tests, 15 PostgreSQL cases, Chrome approval, two-server login and logout passed. See evidence/hub-authorization-integrated-01.log and evidence/hub-login-postgres-01.log.
- M5.16 `b1a7196`: all 23 CLI tests and two Hub journeys passed. Export checked 51 triggers, conflict preflight and origin isolation in evidence/hub-export-cli-03.log.
- M0.08, M0.10 `0788d45`: [CI 49721168396](https://github.com/Pilsner-AI/Pilsner-Private/actions/runs/49721168396) passed 10/10 and [dependency submission 49721168413](https://github.com/Pilsner-AI/Pilsner-Private/actions/runs/49721168413) passed 2/2.
- M9.10 `0788d45`: export 34 passed 473 Rust tests, 59 journeys and 6,674 source checksums. See evidence/community-34-0788d45.log.

- M5.16 `6cc973d`: 72 CLI and Hub tests passed, plus the offline project and typed manual journey. See evidence/hub-typed-integrated-01.log and evidence/hub-typed-delivery-01.log.
- M5.05, M5.13 `ad1853d`: 49 local Hub tests and all 14 separate PostgreSQL cases passed. See evidence/hub-resources-01.log and evidence/hub-resources-pg-01.log.
- M0.08, M9.10 `9b45e9a`: [CI 49717555863](https://github.com/Pilsner-AI/Pilsner-Private/actions/runs/49717555863) passed 10/10. Export 33 passed 460 Rust tests, 59 journeys, 27 manifests and 6,663 source checksums. See evidence/community-33-9b45e9a.log.

- M5.06, M5.07, M5.15 `43b7bd0` through `edd6ce8`: replay after a trigger name collision, revocation during active leases and historical project activity passed on SQLite and PostgreSQL. Chrome passed project filtering and credential changes. See evidence/hub-grant-activity-integrated-01.log and evidence/hub-lease-activity-pg-01.log.

- M5.05, M5.07 Project installation through the Rust connector and daemon, isolated provider turn, restart and replay passed in evidence/hub-project-end-to-end-01.log. Both database suites passed.
- M0.08, M0.10 `4f35f15`: [CI 49712574328](https://github.com/Pilsner-AI/Pilsner-Private/actions/runs/49712574328) passed 10/10; [dependency graph 49712574324](https://github.com/Pilsner-AI/Pilsner-Private/actions/runs/49712574324) passed 2/2.
- M9.10 `4f35f15`: export 32 passed 457 Rust tests, 58 offline journeys, 27 manifests and 6,658 source checksums. See evidence/community-32-4f35f15.log.

- M3.11, M3.17 Terminal worker and bridge checks passed, including physical socket subscriptions and daemon restart. See evidence/terminal-activity-host-02.log and evidence/terminal-activity-managed-01.log.
- M8.09 Static LAN preview 04: both Chrome sizes passed the four pages and demo on the LAN URL. See evidence/lan-site-check-04.log.

- M0.08 `e7364b5`: [CI 49704108822](https://github.com/Pilsner-AI/Pilsner-Private/actions/runs/49704108822) passed 10/10. All four full runs after the runner repair passed.
- M8.09 Public preview 04 passed Chrome at 320, 390, 768, 1024 and 1440 pixels. See evidence/pilsner-app-site-04.log and release/pilsner-app-preview-04.

- M3.04, M3.17 Automatic completion, stop, failure, permission, focus, same-client socket isolation, opt-in and dismissal passed. Deferred completion storage and v20 to v21 recovery passed. See evidence/attention-routing-wire-02.log and evidence/attention-rust-integrated-01.log.
- M9.10 `e7364b5`: export 31 passed 448 Rust tests, 58 offline journeys and 6,644 checksums. See evidence/community-31-e7364b5.log.

- M3.04 Manual unread, mixed batch, same-directory isolation, pending permission preservation and two restarts passed. See evidence/workspace-attention-wire-01.log and evidence/workspace-attention-host-06.log.

- M0.08, M0.09 `e8ed679`: [CI 49697529459](https://github.com/Pilsner-AI/Pilsner-Private/actions/runs/49697529459) passed 10/10 with Rust 1.100.1 and Node 26.15.0. [Dependency submission 49697529443](https://github.com/Pilsner-AI/Pilsner-Private/actions/runs/49697529443) passed 2/2.
- M9.10 `20b0520`: export 30 passed 445 Rust tests, 58 offline journeys and 6,640 checksums. See evidence/community-30-20b0520.log.

- M3.18 `308af2a`, `cfab1ac`: project icon discovery, upload, reset and live observer passed. See evidence/icon-browser-01.log and evidence/icon-live-updates-01.log.
- M1.03, M4.14 `d084111`, `46db55b`: schema 18 upgraded to 19 and the previous Linux binary restored its backup. See evidence/upgrade-v18-v19-01.log.

- M9.10 `eceb562`: export 29 passed 433 Rust tests, 58 offline journeys and 6,632 checksums. See evidence/community-29-eceb562.log.

- M0.08 `3592092`: [CI 49689631789](https://github.com/Pilsner-AI/Pilsner-Private/actions/runs/49689631789) passed 10/10 on the repaired runner.
- M0.09 `733a821`: 1,210 protocol, 26 workflow and 102 relay tests passed. One live relay test skipped. See evidence/relay-local-26-01.log.
- M2.01 `ddbfe5d`, `0473633`, `0101cc9`: registration and retries passed Linux Chromium and scoped policy tests. See evidence/directory-identity-01.log and evidence/onboarding-replay-01.log.
- M5.05 `e75b507`, `aa0a97d`: 41 local Hub tests and ten isolated PostgreSQL cases passed in evidence/hub-register-pg-build-01.log and evidence/hub-project-pg-01.log.
- M1.08 `d5e40ce`: both Node 22 and 26 confirmed the final close frame in evidence/websocket-close-01.log.

- M2.19, M3.18 `3f36979`, `55b44dc`, `a51a71d`: protected project saves, Git status, stale reload, and exact revision round trips. See evidence/project-config-integrated-02.log and evidence/desktop-web-node26-e75b507.log.
- M0.09 `cccd108`, `1e1ed66`, `33a43be`: five Rust workspaces, Node 26 graphical build and nine routing checks passed. Version pins and client dependencies are coordinated.
- M1.04 `e2010fe`: scoped host diagnostics and private log permissions passed in evidence/operational-log-integration-01.log.
- M9.10 `cccd108`: export 26 passed 412 Rust tests, 58 journeys and 6,614 checksums in evidence/community-26-cccd108.log.

- M0.08 `997f5c9`: [CI 49682996641](https://github.com/Pilsner-AI/Pilsner-Private/actions/runs/49682996641) passed 10/10 after the runner repair and sender check fix.
- M1.05, M3.03 `f1a7731`, `86c4cf9`: packaged Electron followed a verified live restart, preserved the draft and reloaded against the new endpoint. See evidence/desktop-restart-package-01.log.
- M2.01 `95c3f65`: owner policy and Git grouping passed with synthetic metadata. See evidence/project-suggestions-integrated-01.log.
- M9.10 `3f089d1`: export 25 passed 407 Rust tests, 57 journeys and 6,609 checksums in evidence/community-25-3f089d1.log.

- M2.17, M3.08, M3.12 `1983196`, `07334eb`: the packaged Linux CLI selected the right agent, project and workspace. The draft survived a full quit without a submission. See evidence/desktop-workspace-package-01.log.
- M5.05, M5.06 `ead5e64`, `b88cced`: 40 Hub tests and nine isolated PostgreSQL cases passed. See evidence/hub-manual-postgres-01.log.
- M0.09, M0.10 `997f5c9`: verified the remote locks, closed superseded #39 and #51-62, and checked successful graph submission in run 49682996679.
- M9.10 `aab3a07`: export 24 passed 405 Rust tests, 56 journeys and 6,602 checksums in evidence/community-24-aab3a07.log.

- M1.05, M3.12 `aab3a07`: the unpacked Linux app started its bundled host, authenticated, synced live changes after reload and reopened the same host. See evidence/desktop-package-managed-01.log.
- M5.05 `b9526d0`: 38 Hub and two desktop bridge tests passed in evidence/desktop-isolation-tests-01.log. Seven PostgreSQL cases are opt-in.
- M0.09 `a360ab6`, `68db80a`: coordinated Vitest, Glob and Minimatch updates passed the clean web build and typecheck in evidence/desktop-package-web-01.log.
- M9.10 `e3b7850`: export 23 passed 399 Rust tests, 56 journeys and 6,595 checksums in evidence/community-23-e3b7850.log.

- M3.02 `2083201`: native/Wasm parity, Electron launch and reload, and the isolated IPC bridge passed on Linux. See evidence/desktop-build-main-01.log and evidence/desktop-electron-smoke-04.log.
- M5.05 `6bb1b5f`, `2c62924`: all seven PostgreSQL cases passed. The v5 fixture checked 260 stable identities and 520 revisions. See evidence/hub-postgres-upgrade-02.log.
- M9.10 `1aa8d6b`: export 22 passed 396 Rust tests, 56 journeys and 6,592 exact checksums. See evidence/community-22-1aa8d6b.log.
- M2.19 `8f89a28`: the real daemon rejected copy or script denial without file changes, then ran approved setup once.

- M0.09 `7f9044c`: GitHub Cargo updater [49668116548](https://github.com/Pilsner-AI/Pilsner-Private/actions/runs/49668116548) passed on all five production roots.
- M2.19 `91f2206`, `84114f9`, `1aa8d6b`: 396 Rust tests and eight journeys passed, plus a real interrupted setup in evidence/workspace-setup-recovery-01.log.
- M5.05 `e5a04ad`: native trigger validation, no-write fixture and Hub browser journey passed. See evidence/hub-public-validation-01.log.
- M0.09 `0ac81ff`, `710e79a`: updated terminal, file watcher, Base64 and Ed25519 dependencies across production roots. See [progress](progress.md) for individual suites.
- M1.05 `bae53c3`: status, opt-in probes, policy denial and same-connection recovery passed in evidence/status-wire-integrated-01.log.

- M1.02, M1.05, M2.17 `6492406`, `0f37a00`, `4df4dc8`: reload, policy, lifecycle and home recovery passed. See [progress](progress.md) for the preflight and recovery evidence.
- M5.14 `bc40585`: monthly and yearly previews passed the integrated Chrome journey and 383-test Rust run. See evidence/calendar-months-integrated-01.log.
- M0.09 `f5c03ee`: clean graphical install, typecheck, 250 navigation tests and four Chrome checks passed in the worker tree.

- M1.05 `f4ca4db`: stopped, starting, stale and running endpoint checks, CLI, host, SSH and strict Clippy passed. See evidence/daemon-status-combined-01.log.
- M1.10, M2.15, M5.14 `f50c484`: 380 Rust tests, the Hub browser journey and both attachment and send CLI journeys passed. See evidence/hub-and-ssh-resume-01.log.

- M1.10, M2.17 `ff470ae`, `73e7e1e`: 374 workspace tests, eight CLI journeys and both special migration runs passed. See evidence/send-combined-01.log and evidence/send-outcomes-migration-01.log.
- M2.15 `972bd29`, `c27f300`, `d428212`, `f50c484`: verified attribution, policy denial and expiration, detach, retry, same-host labels and bridge negotiation. See evidence/managed-detach-01.log, evidence/parent-wire-contract-01.log and evidence/hub-and-ssh-resume-01.log.
- M5.14, M5.15 `5d2a721`, `c58d40e`: Chrome verified bounded tab-local history, organization switching and exact local schedule times. See evidence/hub-and-ssh-resume-01.log.
- M0.09 `57d2892`, `ce74a94`, `654a45e`, `2177718`, `a2ec4c7`: Markdown, browser imports, translation types, embedded Mermaid and the 24 MiB web gate passed in isolated app builds. Native packages remain unqualified.

- M0.10 `0575683`: GitHub [run 49654058338](https://github.com/Pilsner-AI/Pilsner-Private/actions/runs/49654058338) resolved and submitted all five production Cargo graphs.
- M4.13, M2.17 `c88c237`, `5b4fe3a`: forced exits at three publication checkpoints on the large import and multi-result Claude log projection passed. See evidence/batch-and-recovery-01.log.
- M7.16 `0575683`: 1,000 simulated machines passed the release-profile enrollment, expiry and replacement fixture. See [fleet qualification](fleet-qualification.md).
- M0.09 `2b73e4b`, `8e51e5b`: both frozen dependency graphs and all installed graphical SemVer consumers checked. Remote alert closure pending.

- M0.08 `896f59f`: all ten jobs in [run 49642626017](https://github.com/Pilsner-AI/Pilsner-Private/actions/runs/49642626017) passed, including managed host and the final result on the repaired gaming PC.
- M0.10 `a84bc6f`: the read-only Docker resolver emitted complete dependency graphs from five workspaces with no path dependency in the registry graph. See evidence/dependency-graphs-docker-01.log.
- M0.09 `43c4e13`, `d0a0ea9`: 373 workspace tests plus the separate scale import, 6 managed-host and 5 PostgreSQL checks passed. See evidence/integrated-sqlite-hashes-01.log, evidence/managed-sqlite-hashes-01.log and evidence/sqlite-044-postgres-01.log.
- M1.09 `5ed626c`: pinned terminal control, collection, input, resize, legacy restore, chunked replay and exit checks passed. See evidence/terminal-codec-06.log.
- M9.10 `8757883`: 27 manifests, 370 Rust tests, 48 journeys across two invocations and all 6,565 checksums passed. See evidence/community-19-8757883.log and evidence/community-19-schedule-resume-01.log.

- M0.09 `78ba2ee`, `a54bd84`, `7d47c54`, `8757883`: integrated HTTP and WebSocket updates, pinned checkout v7.0.1 and Diff 8.0.4. All 26 focused app diff tests passed. The checkout tag and verified commit match; all three Actions runners report 2.338.2.
- M4.05 `346110d`: 370 workspace tests, six managed-host tests and five CLI journeys passed. The local SSH bridge carried 300 checked terminal replies across ten PTYs. See evidence/combined-transport-01.log, evidence/ssh-terminal-02.json and evidence/managed-transports-01.log.
- M5.15 `c87d7e8`: Hub Chrome history, duration and detail plus all five external PostgreSQL cases passed. See evidence/hub-c87d7e8-postgres-01.log.

- M4.13 `b7e7d50`, `0c3c3ed`: 120,000 mixed-provider timeline rows, 2,000 held queue entries, repeat import and whole-turn bounds at the next native message passed. See evidence/integrated-log-migration-01.log.
- M2.17 `d97ee73`, `8bb9b48`, `b80afc2`: direct and SSH log follow, same-host restart, synthetic native tool activity on six profiles and permission redaction passed. See evidence/log-activity-ssh-01.log and evidence/integrated-log-migration-01.log.
- M5.15 `20bd858`, `a711b8f`: multi-select and scoped run details passed SQLite, Chrome and all five PostgreSQL fixtures. See evidence/hub-a711b8f-postgres-01.log.
- M0.09 `b157b7a`, `916aebc`, `9742644`: four Minimatch 11 copies and seven Glob 13 copies updated. Offline npm ci, 15 local patches, Expo, Metro and 16 app-config tests passed. GPUI was not changed.

- M0.09: SSO remains enabled for management only. Both Enterprise configurations, managed host, issuer, billing and the separate lost-reply check passed. See [progress](progress.md) for the private-sso evidence.

- M4.05: all 12 Rust client tests, strict workspace Clippy, pinned host and project codecs, direct and remote schedules, usage and SSH journeys passed. See evidence/ssh-directory-02.log (Rust checks), evidence/ssh-directory-03.log and evidence/ssh-wire-evidence-01.log.

- M0.08: all six source selections passed the isolated Docker test with read-only volumes. Helm lint and both renders, seven routing checks and three package tests passed. See evidence/ci-source-volume-01.log and evidence/ci-docker-source-gates-01.log.
- M9.10 `d1aeed2`: 364 Rust tests, 47 journeys across two invocations and 6,561 checksums. The initial pairing startup timed out at 20 seconds; unchanged pairing and tunnel fixtures passed on the same snapshot. See evidence/community-18-d1aeed2.log and evidence/community-18-pairing-resume-01.log.

- M3.08 `b2b3868`: five draft suites and 33 tests passed with Rust WASM. See evidence/draft-recovery-b2b3868-01.log.
- M1.09, M4.10 `f3b730d`: all 11 client tests, strict Clippy and 3,000 multiplexed PTY replies passed. See evidence/client-binary-01.log and [performance](performance.md).

- M1.13, M4.14 `4789c0a` plus streaming verification: 69 storage tests and three recovery/worktree journeys passed, including 1,100 registrations. See evidence/managed-recovery-scale-01.log.

- M9.10 `b333d88`: clean export passed 363 Rust tests, 47 offline journeys and 6,558 checksums. See evidence/community-17-b333d88.log.
- M4.06 `017f2d1`: relay build, types and 102 local tests passed; hosted test disabled. See evidence/relay-ci-017f2d1-01.log.
- M8.14: offline billing workflow, two issuer checks and recovery from a lost issuance reply passed. See evidence/billing-ci-standalone-01.log and evidence/issuer-b333d88-01.log.

- M9.10 `345be09`: 363 Rust tests, 45 offline journeys, 27 manifests and 6,554 before/after checksums passed. See evidence/community-16-345be09.log.
- M2.17 `6f23f5f` plus scope checks: five synthetic agent, prompt and rewind journeys passed. See evidence/agent-logs-update-02.log.

- M2.17: workspace creation through explicit local and worktree isolation, visibility inheritance, public view, ref selection, PR checkout and legacy positional scripts passed. See evidence/workspace-create-01.log and evidence/workspace-branch-02.log.
- M6 `8833426`: all six managed-host tests, formatting and strict Clippy passed locally. See evidence/managed-host-8833426-01.log.

- M2.17 `00a72ad`: three host policy tests, agent lifecycle, listing, inspection, managed worktrees and two workspace journeys passed. See evidence/workspace-lifecycle-01.log and evidence/workspace-list-01.log.
- M9.10 `af83c4f`: 363 Rust tests, 43 offline journeys and all 6,548 source checksums passed. See evidence/community-15-af83c4f.log.

- M5.15 `921cd91` plus the rank fix: all five PostgreSQL cases, 21 Rust Hub tests and Chrome passed. See evidence/hub-activity-sort-02.log.
- M0.09 `af83c4f`: clean app install, 1,445 graphical tests and the web export passed. See evidence/web-af83c4f-qualified-01.log.

- M2.13, M2.17 `a0d1cfc`, M5.15 `1028d20`: 23 Rust Hub tests, four CLI and MCP journeys, Chrome and five isolated PostgreSQL tests passed. See evidence/worktree-permit-activity-03.log and evidence/hub-activity-pg-02.log.
- M2.02 `c008109`: checked live branches, launch scope and ambiguous directory/branch matches. See evidence/worktree-cli-binding-02.log.

- M9.10 `cbba4a0`: independent Community build passed 361 Rust tests and 42 journeys; 27 manifests and 6,544 checksums verified. See evidence/community-14-cbba4a0.log.
- M2.02, M2.17: strict Clippy, build and all three Git, MCP and project journeys passed. See evidence/worktree-cli-recovery-01.log.

- M5.15: five PostgreSQL 16.16 checks passed including full and summary activity from separate connections, reply status, attempt count and private output exclusion. Fixture cleanup passed; the private engine was stopped. See evidence/hub-reply-pg-01.log.

- M2.17 `befd6ad`, M5.15 `dd44799`: scoped agent inspection, modes, list and OpenCode journeys, strict Clippy, 21 Hub tests and the Chrome activity journey passed. PostgreSQL runs separately. See evidence/inspect-replies-01.log.
- M0.09 `6a58e8e`, `1c519ac`: 155 desktop tests, clean npm resolution, archive round trip and updater metadata checks passed. See evidence/desktop-deps-01.log, evidence/desktop-updater-02.log and evidence/desktop-deps-smoke-01.log.

- M2.17 `bc66dec`: CLI listing, project formats, original host workflow and workspace annotations passed together. M5.14 `3d8ecd8`: 20 Hub tests and the Chrome journey passed, with two PostgreSQL tests separate. See evidence/list-project-hub-01.log.
- M2.01 `bb7b8dc`: project selection, atomic registration, Git initialization, replay, old project scripts, the pinned wire codec and MCP worktrees passed. See evidence/cli-project-binding-01.log.
- M2.17 `133ebf4`: 357 Rust workspace tests passed, zero failures and five PostgreSQL cases separate. Formatting, strict Clippy and the workspace build passed.

- M2.17 `133ebf4`: all eight scoped CLI/MCP/host journeys passed after moving prefix resolution to the host and binding terminal commands to the launch workspace. See evidence/integrated-scopes-01.log.
- M2.03 `c628841`, `df63bf0`: a remote password session respects workspace terminal policy. The Linux PTY fixture exercised real keys, line ranges, names, ambiguous matches and legacy scripts. See evidence/mode-terminal-policy-01.log and evidence/cli-usage-mode-terminal-01.log.
- M2.13 `8593dc6`: three Rust tests and three journeys passed, including immediate provider completion on cancel, an explicit interrupt and queue holds across restart. See evidence/permit-interrupt-02.log.
- M2.09 `4731052`: OpenCode variant selection, resume, default, clearing, blank input and rejection before send passed. See evidence/opencode-variant-validation-02.log.
- M4.13 `52c612e`: 12 migration tests passed with prepared label recovery, committed state and malformed journals. See evidence/opencode-variant-host-01.log.
- M0.09 `1a11fd2`: both graphical and GPUI lock checks passed. Verified Babel transforms and source maps, Ajv schema resolution and an EAS CLI loopback WebSocket exchange.

- M2.09 `7cf922e`: 41 provider and catalog tests plus strict Clippy passed. Explicit OpenCode variants require a selected model; launch checks membership before submission.
- M2.16 `8a89de6`: six usage tests and the local MCP profile journey passed with model selectors, aliases and defaults.
- M4.13 `62f21e6`: all 11 migration tests and strict Clippy passed, including three forced exits and a mixed-provider import. No live provider or power-loss tests.
- M0.09 `3a91aba`: Axios followed a loopback redirect with follow-redirects 1.16.3. Only that lock entry changed. `f43a193` passed stage, dependency and three-product smoke checks on the patched-transport-2 track.

- M0.09 `55f54ef`, `382fda4`: XML, redirects, temporary files and the stable Wrangler/Miniflare toolchain passed local checks. Health and bidirectional relay v1/v2 passed offline. See evidence/wrangler-relay-stable-02.log.
- M0.12 `4475bf2`, `1cd174a`: authenticated startup, reconnect and PTY smoke passed on both patched package references and Pilsner. See evidence/published-patched-02.json. Historical performance measurements stay separate.

- Operations: Graph reports Email on the verified nondefault domain. Exchange trace confirmed one delivery each for the support alias and an unused address, with the scoped rule redirecting the latter. See [business mail](business-mail.md).
- M0.09 PR #7 merged. Closed superseded Dependabot PRs #10, #12, #13, #14, #15, #17, #18 and #24 after matching their targets in main. Twenty PRs remained at review time.

- M2.11 `ffbdbc5`: 349 workspace tests passed, five PostgreSQL fixtures separate. Six managed-host tests, strict Clippy in both workspaces and the v0.21.3 installation protocol passed. See evidence/provider-installation-checks-01.log, evidence/provider-installation-wire-01.log and evidence/managed-installation-02.log.
- M0.08 `0abb35f`: all ten jobs in Actions run 49596791437 passed. Independent Community job 152729457864 passed 35 offline journeys and validated 6,525 files.
- M0.09 Combined client: npm lock resolution, KaTeX, Markdown, Mermaid and the stale-asset gate passed against the isolated installed tree. See evidence/client-security-integrated-04.log and evidence/client-final-renderer-01.log.
- Operations: Exchange returned enabled shared mailbox, six addresses, matching redirect and exception, and valid DKIM after Cloudflare propagated both CNAMEs. No sending or bot permissions assigned.

- M8.09 `cf4268d`: Chromium verified all four standalone pages at five widths and the six service routes at desktop and mobile widths. Contact links are focusable; the sales form is service-only. See evidence/site-contact-03.log.
- M0.09 `414b364`: EAS 28.4.0 and shell-quote 1.11.0 passed a clean install of 2,414 packages, all 15 local patches, SDK 57 resolution and offline CLI and quoting checks. No tar 6 entries remain in this client lock. Two audio examples resolve the patched Babel 7.29.6 in a5b9e42.

- Mail: Microsoft Graph verified the domain and Exchange confirmed one shared mailbox with six addresses and an explicit FullAccess grant for the requested user. Both authoritative and public DNS resolvers returned the new mail records.
- Dependencies: merged #7 locally (checksums compared to RubyGems), updated GPUI cross-spawn in 894e815 and applied five narrow root npm lock updates in 9cca190. Clean install, unchanged regeneration and targeted npm smoke tests passed. The subsequent EAS upgrade removed tar 6.

- M0.08 `771c1c2`: GitHub Actions run 49588496736 passed the selected core, managed host, browser and independent Community jobs. Packaging was not selected.
- M2.17 Provider and permit CLI: 13 Rust tests, four local CLI/MCP journeys, pinned contract, build, formatting and strict Clippy passed. See evidence/provider-permit-cli-02.log.

- M2.19 Script ls, start and stop: shared roots, exact script names, permissions, real service response and shutdown, human and JSON output, negotiation and pinned wire contract passed. See evidence/script-cli-01.log and evidence/script-cli-exact-02.log.

- M9.10 `771c1c2`: GitHub job 152706094619 verified 6,515 files, 27 internal manifests and 31 offline journeys in a standalone Community build. Managed-host job 152706094694 also passed.

- M4.02 Heartbeat creation, owner-scoped cadence edits and deletion passed the CLI and MCP journeys. Restart, held schedules, policy denial and replay were exercised. Four daemon tests, formatting, locked build and strict Clippy passed. See evidence/heartbeat-cli-integration-01.log.

- M1.07 The CLI rejected a host lacking relative expiry support before sending a schedule request. The supported-host CLI journey, pinned client contract, workspace formatting and strict Clippy passed. See evidence/schedule-expiry-negotiation-01.log.
- M2.17, M4.01 `0f28ebf`: 338 Rust tests, all three schedule journeys, formatting and strict Clippy passed. Five PostgreSQL cases separate. See evidence/schedule-cli-integrated-02.log.
- M4.01 `39f51b1`: six managed-host tests, formatting and strict Clippy passed. See evidence/managed-schedule-39f51b1.log.
- M1.07 Directory suggestions: the pinned client and real host agreed on directory results, file suffixes, limits and unregistered scope. Search, shared-root isolation and archive/restore also passed. See evidence/directory-schema-01.log.
- M9.15 `6b787c7`: GitHub job 152660661813 passed all five image smoke tests (Hub, host, relay, management and managed host) with isolated fixture volumes.
- M0.10 `6b787c7`: both jobs in dependency submission 49577497537 passed on the designated runner. Artifact 16898317612 contained 439 packages (48 direct), no dangling references and the correct source revision, ref and detector.
- M4.01 `39f51b1`: the graphical fixture verified preserved source files, a separate branch, the synthetic provider's working directory and thinking setting, rejected edits, clearing limits and replay. The pinned contract, both policy checks, strict Clippy, four end-to-end journeys and parity validation passed across the recorded runs. See evidence/graphical-schedule-02.log and evidence/integrated-schedule-followup-03.log.
- M9.10 `6b787c7`: GitHub job 152660661766 passed 333 Rust tests, 29 offline journeys, 27 internal manifests and export verification for 6,509 files. Five PostgreSQL cases separate.
- M4.01 `8ea507c`: four daemon and six storage cases, plus schedule, heartbeat and workspace journeys passed with a real disposable Git repository. See evidence/worktree-scheduled-build-01.log and evidence/schedule-git-stack-02.log.
- M3.04 `0c79756`: Chromium reopened the subscribed archive head and resumed the same synthetic provider thread. See evidence/browser-archive-head-01.log.
- M4.01 `7fea230`: both scheduled prompt actions use stdin and preserve the invocation key. All 18 automation tests and strict Clippy passed.
- M0.09 `0a3ab58`: jobs 152643607931 and 152643599073 used the dedicated Dependabot runner. Docker succeeded. The Cargo job exposed generated GPUI paths; the corrected configuration passes local root checks (evidence/dependabot-roots-01.log).
- M4.01 `1f8b96a`, `6ff9256`, `bdfba3f`: six storage tests including Git reservation, atomic publication and replay, ten MCP tests, two daemon cadence checks and 18 automation tests passed in their respective workspaces. The scheduler wrapper and host integration are tracked separately.
- M0.10 `6b787c7`: 439 Cargo packages in the local detector output, package fixture tests and export lint passed. See evidence/github-move-graph-01.log. The pinned provider snapshot suite passed all nine tests; see evidence/protocol-provider-collection-01.log.
- M0.02, M0.08, M0.09: the private Pilsner-AI app pushed `9846279` and read back the same SHA. The original labeled runner is online, Actions and Dependabot alerts are enabled and automatic security fixes are enabled and unpaused. The workstation requests tokens for Pilsner-Private only. See [workstation](workstation.md).
- M4.01 `255b7a3`: three storage and three upgrade tests, two daemon schedule checks, the denied-archive regression and both MCP journeys passed. Workspace formatting, strict Clippy and parity validation passed. See evidence/schedule-archive-verify-03.log, evidence/schedule-authority-01.log and evidence/schedule-archive-journey-03.log.
- M9.10 `deda5a7`: standalone export passed 317 Rust tests, all 29 offline journeys and exact post-run checksums for 6,502 files. All 27 manifests were internal. Private engine stopped after container and volume cleanup. See evidence/export-ci-deda5a7.log.
- M2.02, M2.12, M2.18, M5.07 `fd4c312`: 321 Rust tests, six managed-host tests and both strict Clippy checks passed, including the Hub timeout fix. Five database-backed tests run separately. Pushed through b962bd0. See evidence/wire-mode-integrated-01.log and evidence/managed-worktree-mode-01.log.

- M2.12 `fd4c312`: the pinned send-message client rejected an unknown mode, applied a valid mode and replayed the request without another prompt. See evidence/wire-mode-integrated-01.log.
- M5.07 `218fdc1`: an identical retry after a lost status acknowledgment kept one execution attempt. Stale leases remained invalid. See evidence/hub-retry-01.log.
- M2.02 `4b0a301`, M2.12 `9cc16e3`: five authorization tests and four synthetic MCP journeys passed. See evidence/mode-and-change-01.log.

- M4.14 `ed80cbf`: the recovery fixture now owns the daemon through both shutdowns. The full archive, restore, held queue and cleanup passed. Worktree creation has its own test deadline consistent with Git. See evidence/restore-owned-daemon-02.log.

- M4.04 `7a41d7f`: seven host-link tests, directory policy revocation, label changes, re-pair, 60-second expiry, connection failure, relay pairing and scope tests passed. See evidence/partial-and-hosts-01.log.
- M4.08 `a161f1c`: 16 dictation tests, voice authorization and all three pinned codec journeys passed. Preview failure, cancellation and finish priority preserve the complete recording. See evidence/partial-and-hosts-01.log.
- M2.18 `324c2b3`: all MCP arguments use stdin. Both stdio tests and the parity ledger passed. See evidence/mcp-private-stdio-01.log.
- M1.03 `a3930cd`: the private instruction receipt, restored backup and three database upgrade tests passed. See evidence/instruction-storage-01.log.

- M4.08 `f8bb4ed`: 13 Rust voice tests, scoped policy regression, three authenticated journeys and pinned codecs passed. Denied speech cannot be revived, and selecting the same agent picks up a reloaded transcriber. See evidence/live-voice-bindings-03.log.

- M8.09: the read-only Cloudflare zone lookup on 2026-12-15 returned one active, unpaused full zone for pilsner.app. No DNS or deployment change. See evidence/pilsner-app-zone-01.json. Use the prefilled Wrangler verification URL for future device requests.
- M9.10 `a9f28a2`: 296 Rust tests, 28 offline journeys including SSH teardown, and exact checksums for all 6,493 files passed in the standalone build. Five PostgreSQL tests run separately. No remaining containers or volumes; private engine stopped. See evidence/export-ci-a9f28a2.log.

- M4.05 `d980fa3`: ten connection and framing tests, SSH child cleanup including failures, pairing and tunnels passed. See evidence/ssh-reap-01.log and evidence/ssh-reap-regression-01.log.
- M4.08 `dac20fd`: 12 dictation tests, six managed-host tests and two pinned codec journeys passed, including same-ID socket isolation, replay, cancellation and reaping. No microphone or live speech model. See evidence/dictation-codec-01.log.
- M2.18 `b52616b`: 284 Community tests passed, five PostgreSQL tests run separately. Six managed tests, builds, formatting and strict Clippy passed. See evidence/combined-voice-notify-01.log and evidence/managed-voice-modes-01.log.

- M2.18, M4.08 `c2191b6`: seven offline MCP journeys passed including the separate corrected notification rerun. The forge simulation read page two, reported a stale snapshot beyond the cap, redacted check names and deduplicated notices. See evidence/combined-voice-notify-journeys-01.log and evidence/mcp-notify-dispatch-02.log.

- M2.18 `bbbfafa`: both integrated reruns passed at normal deadlines. Session close and resume took 16.4 s; schedule edits and removal took 7.5 s. The targeted recovery and policy run passed all 15 tests. See evidence/retest-close-schedule-02.log and evidence/registration-recovery-01.log.

- M4.08 `fcc3e4f`: the pinned inbound and outbound codecs validated all five actual playback frame types. Test inputs stayed off the command line. See evidence/voice-codec-02.log.
- M2.03 `535e11b`: all five worker checks passed in 2.03 s at unchanged readiness limits. See evidence/registration-recovery-01.log.
- M6.02 `1419605`: two Enterprise cursor tests passed with managed hooks enabled, including atomic failure and retry. See evidence/enterprise-schema-transaction-01.log.

- M0.03 `33ef019`: all 20 development storage checks passed in main and the voice tree. The worker rejected a forged main target directory. Root storage remained read-only.

- M1.12 `67c5230`: 28 CLI, client and automation tests passed including bounded stdin, child timeouts and error redaction.
- M4.08 `38bcee7`: six Rust synthesis checks and a local eSpeak NG sample passed. No audio hardware involved.
- M2.18 `2146529`: six managed-host tests and strict Clippy passed. The forge journey verified launch context, untrusted comment filtering, stale results, restart, deduplication and unsubscribe.

- M2.18 `5a84278`: all six managed-host tests and strict Clippy passed. M9.10: all five worktree creation tests and formatting passed; see evidence/worktree-setup-budget-01.log.

- M5.01 `c40cab7`: all five PostgreSQL 16.16 cases passed on the isolated Unix socket with normal runtime limits. Container and volume inventories empty after cleanup.
- M2.18 `8c491d6`: five combined stdio journeys passed: provider profiles, heartbeat creation and deletion, permission decisions, host pairing and ordinary schedules. Live integrations, model-specific usage, host labels and reachability remain open.
- M2.18 `3e95a11`: six isolated journeys passed including agent creation, held prompt replay, rejected steering without interruption, worktree adoption and archive, schedule receipts, activity and workspace metadata.
- M9.10 `e13263e`: all eight private upload tests passed under umask 022; ordinary host permissions checks are unchanged.

- M2.11 `175606e`: five focused ACP probe tests including delayed cooperative exit passed. The pre-integration suite passed 268 Rust tests, formatting and strict Clippy; five PostgreSQL cases run separately.

- M2.18 `8ecc20b`: six MCP journeys and host/service journeys passed together. Includes terminal ownership and keys, activity redaction and mode checks, plus new-agent schedule filtering and receipt replay. The managed-host suite passed six tests.

- M2.18 Agent discovery: exact counts, attention order, ranked search, disabled providers, workspace boundaries, private tab labels and legacy listing. See tests/mcp_workspace_journey.py and the storage automation_directory tests.

- M2.18 `7896518` (pushed): 257 Community tests and six managed-host tests passed, including policy denial of a resolved model alias and atomic rollback with concurrent label edits.

- M9.10 `582f321`: standalone export 13, 27 local manifests, 255 Rust tests, 13 CLI journeys and 6,432 checksums. Five PostgreSQL tests need a separate database.
- M2.18 `d26df22`: provider summaries, selected model probes, draft controls and failure redaction. Script tools verified trust, restart, isolated workspaces, removed definitions and exit reporting.

- `5069cc3`: workspace labels, pins, agent metadata, replay and browser restart.
- `cf2386b`: project name overrides, migration and two-browser synchronization.
- M5.07 `38d8bd5`: deterministic reply retry boundaries at 1,999 and 2,000 ms.
- M3.04 `5907a11`: pinned directory cursors, Chromium offline reconciliation, 247 workspace tests and strict Clippy.
- M0.03 `39e162a`: checkout relocated beside the other projects, all 26 linked worktree HEADs retained. Storage audit and push with relocated identity passed.
- M8.09 `f04e7f6`: six service routes, four public pages, desktop and mobile demo checks, Cloudflare dry run and local archive verified. See commercial/site/README.md.
- M2.03 `0e9a147`: terminal registration loss, idle retirement, ownership replacement, live PTY and host restart verified on Linux.
- M2.18 `2c7d309`: local workspace discovery, inspection, atomic edits and agent status/name/label tools passed the two-restart journey. Provider handoff checked the exact workspace, agent and host.
