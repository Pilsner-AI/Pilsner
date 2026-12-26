# Release readiness

The live website and the private Linux development preview are available.
There is no complete production build. See [publication record](production-release.md).
The owner removed the long soak. This is not a passed stability result.

Run `python3 -B scripts/parity.py` in a guarded slot for current counts.
The [ledger](parity.json) is the source of truth. Required mobile and desktop
journeys, real-provider checks, deployment, browser, wire and migration work
remain. A checked-in filename or a matching symbol does not prove behavior.

- Linux x86_64: build and focused runtime/browser tests have run. Native
  Windows, macOS, Linux ARM64, iOS and Android results are still needed.
- Identity and Hub: Keycloak 26.4.7 OIDC and SAML passed against the console.
  PostgreSQL Hub passed 33 isolated cases with schema 21. Live third-party
  webhook and provider delivery still need verification.
- Commercial: local issuer, billing and offline activation fixtures exist.
  Stripe test-mode reconciliation and purchase-through-renewal evidence is
  still needed. No live purchases.
- Distribution: refresh the clean Community export, native packages, signed
  updates, rollback, license attribution and comparable performance results.

See [distribution checks](release.md) for the qualification record format.
The CLI/worker archive is one component of the full distribution. Neither a
local archive nor a green path-filtered workflow is the production release.
