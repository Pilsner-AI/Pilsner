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
  One flag was not judged by the reference renderer. Android device
  and release qualification, Windows, macOS, Linux ARM64 and iOS remain.
- Identity and Hub: Keycloak 26.4.7 OIDC and SAML passed against the console.
  PostgreSQL Hub passed 34 isolated cases with schema 22 and a separate
  dump/restore drill from schema 21. Live third-party
  webhook and provider delivery still need verification.
- Commercial: hosted [Stripe sandbox checkout](evidence/stripe-sandbox-20261226.md),
  paid proration, billing reconciliation and offline revision import passed.
  Verify direct webhook delivery, renewal and cancellation. No live purchases.
- Distribution: refresh the clean Community export, native packages, signed
  updates, rollback, license attribution and comparable performance results.

See [distribution checks](release.md) for the qualification record format.
The seven-executable Linux archive is one component of the full distribution. Neither a
local archive nor a green path-filtered workflow is the production release.
