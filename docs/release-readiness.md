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
  PostgreSQL Hub passed 43 isolated cases including continuation and a separate
  dump/restore drill from schema 21. Live third-party
  webhook and provider delivery still need verification.
- Commercial: hosted [Stripe sandbox checkout](evidence/stripe-sandbox-20261226.md),
  signed CLI-forwarded invoice delivery, paid proration, offline revisions,
  account recovery and cancellation at term end passed. Verify a public
  endpoint and a provider-driven automatic renewal. No live purchases.
- Distribution: refresh the clean Community export, native packages, signed
  updates, rollback, license attribution and comparable performance results.

See [distribution checks](release.md) for the qualification record format.
The seven-executable Linux archive is one component of the full distribution. Neither a
local archive nor a green path-filtered workflow is the production release.

## 2026-12-27 candidate review

Candidate package `pilsner-linux-x86_64-0.1.0-f4fe6358.tar.gz` was built from
the Meshify release profile. SHA-256:
`b9e7fd5fedd1323fbcd2d73617102e65ceaf6615a65c901f306475982b4d3d2b`.
The Linux signed-update test installed, upgraded and rolled back using a
test key. The installed CLI and terminal worker authenticated at each step.
All four signed-update tests passed (`rc-203.log`). Rebuild before
publication; this candidate predates the paired MCP dispatch fix.

The current ledger has 1,430 verified, 131 inventoried and 108 excluded rows.
The independent export at `f1cefa34` passed 160 offline Community journeys
and verified all 7,289 files before and after the build. A separate schema
31 to 32 upgrade and rollback preserved the host ID and original operation receipt. See [progress](progress.md)
for the later changes and integrated verification.
The production verifier still blocks native platform, external integration and
commercial qualification records for the current commit.
