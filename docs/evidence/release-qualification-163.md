# Release qualification at `af0b53cb`

The feasible Linux and packaging checks ran in an isolated Meshify SSD slot with offline dependencies and disposable homes. No system Docker socket, customer data, live provider account, or external service was used.

- `scripts/release_candidate_test.py` passed reproducible archive output, legal-file inclusion, modes, SHA-256 manifest checks, production blocking, and rejection of partial, stale, corrupt, unrelated, and modified evidence.
- `scripts/ci/route_test.py` passed all 10 route-selection cases for the Community, Hub, issuer, billing and site workspaces.
- `daemon_shutdown_journey.py` passed graphical shutdown refusal, acknowledgement, clean exit, and persisted restart.
- `daemon_restart_journey.py` passed graphical and CLI refusal, terminal preservation, explicit teardown, and verified replacement.

The release candidate script still correctly blocks `--production`: this commit has no complete current-commit qualification records for every required native platform, external integration, and commercial check. Windows, macOS, Linux ARM64, iOS, Android release signing/device coverage, live identity/provider webhooks, issuer delivery, billing renewal/cancellation, and Stripe live purchase flows remain unqualified. Existing Linux/X11 and Android development-preview evidence is not promoted to production qualification. No fake platform or external evidence was generated.

Raw logs are under `/srv/meshify/.meshify-work/build/pilsner/evidence/release-163/`.
