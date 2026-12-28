# Release readiness

The synchronized `main` branch is the current source head. The public beta website and both
repositories are synchronized. Distribution rehearsal, current browser QR geometry,
canceled-plan persistence and Claude permission steering now have current
evidence. Stable publication remains closed: iOS native qualification, native
owner QR tile geometry, the remaining Claude task/background suite and non-Linux
native packaging still lack passing evidence.

The public beta launch is complete. `Pilsner-AI/Pilsner` is public, `v0.2.0-beta.3`
is published, and `pilsner.app/download` serves its verified Linux archive.
This is a beta launch; the stable verifier remains closed below.

The live website and the private Linux development preview are available.
There is no complete production build. See [publication record](production-release.md).
The owner removed the long soak. This is not a passed stability result.

The latest candidate is from `0d16253b3ae63a789c367cdf2b9fb16e432d7489`.
Its archive is stored at
`/srv/meshify/.meshify-work/build/pilsner/release/current-0d16253b/pilsner-linux-x86_64-0.2.0-beta.3-0d16253b.tar.gz`
with SHA-256 `5cf7f83623253ad217eeeab550c129510a0951f53d399472a16d75cdb2878d88`.
The full Rust test suite, strict Clippy, app typecheck and package verifier
passed for prior candidates; this candidate additionally passed the independent
Community export and release package verifier.

The current Community export contains 7,381 source files; the preceding
independent export verified 29 manifests and 172 offline journeys. The current
archive is a local candidate and is not published as a stable release.
The [current blocker record](evidence/release-blockers-20261228.md) lists the
remaining stable-release work.

Run `python3 -B scripts/parity.py` in a guarded slot for current counts.
The [ledger](parity.json) is the source of truth. Required mobile and desktop
journeys, real-provider checks, deployment, browser, wire and migration work
remain. A checked-in filename or a matching symbol does not prove behavior.

- Linux x86_64: build and focused runtime/browser tests have run.
  [Android 16 x86_64](evidence/android-20261226.md) passed connection, chat,
  relay revocation, keyboard and restart checks with a development signature.
  Terminal captures passed 934 layout and 204 judged identity checks.
  [Image previews and draft recovery](evidence/mobile-182.md) also passed on
  the emulator. One flag was not judged by the reference renderer. Android device
  and release qualification, Windows, macOS, Linux ARM64 and iOS remain.
- Identity and Hub: Keycloak 26.4.7 OIDC and SAML passed against the console.
  PostgreSQL Hub passed 46 isolated checks including continuation and a
  dump/restore drill from schema 21. Live third-party
  webhook and provider delivery still need verification.
- Commercial: hosted [Stripe sandbox checkout](evidence/stripe-sandbox-20261226.md),
  signed CLI-forwarded invoice delivery, paid proration, offline revisions,
  account recovery, a Stripe-created cycle invoice with accelerated sandbox
  collection, offline revision three and cancellation at term end passed.
  Verify a public endpoint and unattended collection. No live purchases.
- Distribution: refresh the clean Community export, native packages, signed
  updates, rollback, license attribution and comparable performance results.

See [distribution checks](release.md) for the qualification record format.
The seven-executable Linux archive is one component of the full distribution. Neither a
local archive nor a green path-filtered workflow is the production release.

## 2026-12-27 real forge and Changes qualification

- The current Rust-backed Chromium Codex tool-call and out-of-band command
  journeys passed with the isolated real Codex CLI. See
  [Codex browser parity](evidence/codex-parity-20261227.md).

- The current Rust-backed Chromium Changes pane suite passed 67 of 69 cases,
  with two intentional Rust subfolder-scope skips and no failures. The focused
  transfer case also passed branch push and upstream recording. See
  [current Changes evidence](evidence/browser-changes-current-20261227.md).
- The real GitHub auto-archive journey passed PR creation, merge, worktree
  creation, automatic archive, manual restore and the post-restore latch. See
  [real auto-archive evidence](evidence/auto-archive-real-20261227.md).

## 2026-12-27 candidate review

The transfer hardening commits `c8282aa3`, `fc0654dc`, `87df8812` and
`5365fcea` now carry the configured Git executable through Rust push/pull,
preserve effective Git-config refusal, and qualify the daemon and focused
browser journeys. The ledger currently reports 1,547 verified, 115 excluded
and 7 inventoried rows. This remains a beta qualification update; the native,
external-integration and commercial gates below are still open.

## 2026-12-27 beta publication

The Rust release build from `853994523808818de4292aa191846b13e91a33be` passed
the package executable and legal-file smoke checks. The prerelease
`v0.2.0-beta.3` is published in the private repository with archive SHA-256
`aeb0bb60d45942f4fed66b503c64a4284afe5df0ed48a2c1203939aa62d5bc25`.
The responsive pairing QR fix passed its focused browser journey, while the
CLI worker-stack and stream burst checks remain green. This publication is
explicitly a beta: 15 parity rows remain inventoried and native-platform,
external-integration and commercial qualification records are not complete
for this commit.

Candidate package `pilsner-linux-x86_64-0.2.0-beta.1-8c51abd3.tar.gz` was built from
the Meshify release profile. SHA-256:
`d46c5ff50fa93f5c22faad8650c926b4fe784967988036bc5f53e59c2e4805f6`.
All four test-key install, discovery, upgrade and rollback checks and
the reproducible packaging check passed (`rc-beta-237.log`). The separate
offline signer hashed all 51,049,683 archive bytes. The release binary
verified that envelope with a disposable key and reported the same
installed version (`signer-rehearsal-239.log`). The archive predates
the targeted OpenCode refresh fix and schema 34 and has no production signature.

The current ledger has 1,524 verified, 36 inventoried and 109 excluded rows.
The independent export at `fd63cc6d` passed 172 offline Community journeys
and verified all 7,345 files before and after the build. The fixed integrated
checkout passed 1,104 Rust tests, 50 intentional ignores, strict Clippy and
app typechecking. A separate schema
33 to 34 upgrade and rollback preserved the host ID and original operation receipt. See [progress](progress.md)
for the later changes and integrated verification.
The production verifier still blocks native platform, external integration and
commercial qualification records for the current commit.

The private Community staging repository contains one parentless commit
`0b1ccbeb742f10c401d06df55016e39b23bb29a6` with tree
`5a13da5491871aaa7ea3c91df09f95f568e76e94` and 7,356 files. It remains
private pending production qualification and publication.
