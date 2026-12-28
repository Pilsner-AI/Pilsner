# Pilsner Handoff

Updated 2026-12-28 after the Roam collaboration work and public README/profile
refresh.

## Source and remotes

- Checkout: `/srv/meshify/.meshify-work/projects/pilsner`
- Build and evidence: `/srv/meshify/.meshify-work/build/pilsner`
- Private development remote: `Pilsner-AI/Pilsner-Private`
- Public product remote: `Pilsner-AI/Pilsner`
- Organization profile: `Pilsner-AI/.github`
- GitHub access: `/srv/meshify-work/private/pilsner/github-app/run`
- Current checkout is synchronized with `origin/main`; use `git rev-parse HEAD` for the exact handoff commit.

## Product state

Roam collaboration is implemented across the Rust daemon, SQLite storage,
protocol, client, Hub, hosted Remote primitives, and workspace People panel.
The implementation includes roles, revision checks, revocation, single-use
invite redemption, presence, anchored comments, idempotent scoped action
receipts, and content-blind relay routing.

The public README and organization profile are current. The product remains one
release stream; Enterprise capabilities unlock through licensing in the same
product.

## Verification

- `cargo clippy --locked -p pilsner-domain -p pilsner-storage -p pilsner-remote -p pilsner-daemon --lib -- -D warnings`
- Roam storage, Hub, and Remote tests pass.
- Protocol validator build and collaboration contract tests pass.
- Client package build passes.
- App typecheck reports only the two pre-existing errors documented in the release records.
- Pairing QR browser geometry passed at default and 320px compact widths.
- `python3 -B scripts/parity.py`: `1551 verified`, `3 inventoried`, `115 excluded`.

## Stable release blockers

The latest Linux candidate is non-publishable by design. Remaining evidence is
native iOS/Windows/macOS/Linux ARM64/Android qualification, the complete Claude
background/task suite, live external Hub and identity integrations, public
Stripe lifecycle verification, and the final production rehearsal/export.
Do not claim stable production release until the verifier accepts those records.

## Next session

1. Read this file, `docs/release-readiness.md`, `docs/evidence/release-blockers-20261228.md`, and `docs/backlog.md`.
2. Keep all build, browser, export, and evidence output under `/srv/meshify/.meshify-work`.
3. Re-run the focused Roam tests after any protocol or schema changes.
4. Use the GitHub App helper for pushes; do not use GitHub CLI credentials.
5. Continue native and external qualification work; stable publication remains gated by the release verifier.
