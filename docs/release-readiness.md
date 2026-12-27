# Release readiness

The live website and the private Linux development preview are available.
There is no complete production build. See [publication record](production-release.md).
The owner removed the long soak. This is not a passed stability result.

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

## 2026-12-27 candidate review

Candidate package `pilsner-linux-x86_64-0.1.0-191020ff.tar.gz` was built from
the Meshify release profile. SHA-256:
`42c469827cedcf70dbceb4316511676f75d70298711eabad0cd44d5acabf5ddc`.
All four test-key install, discovery, upgrade and rollback checks and
the reproducible packaging check passed (`rc-221.log`). This revision
includes authored triggers and schema 33. It predates the migration
fixture refactor, picker and startup recovery changes. Use a fresh version
and production signatures for public distribution.

The current ledger has 1,508 verified, 52 inventoried and 109 excluded rows.
The independent export at `940cd6c0` passed 169 offline Community journeys
and verified all 7,317 files before and after the build. A separate schema
31 to 32 upgrade and rollback preserved the host ID and original operation receipt. See [progress](progress.md)
for the later changes and integrated verification.
The production verifier still blocks native platform, external integration and
commercial qualification records for the current commit.
