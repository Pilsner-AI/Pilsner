# Upstream internal-surface reconciliation (2026-12-25)

> 2026-12-26 correction: the blanket scope/coverage conclusion below is
> superseded. See [the ledger audit](../parity.md). Only direct scenario
> evidence counts. A missing external account is not an exclusion.

The frozen Paseo inventory includes source-level implementation files and
release-document headings that are not product contracts in Pilsner. Pilsner's
Electron host is intentionally a small Rust-engine bridge (`apps/desktop/*.cjs`)
with the shared workspace client; it does not ship Paseo's TypeScript desktop
module tree. The mobile `.mjs` entries are upstream device-test scripts, not
shipped Pilsner APIs, and native device qualification is tracked separately.
The `DEPLOY` entries are editorial release-process headings replaced by
Pilsner's own `docs/release.md` and CI workflows.

These rows are explicitly excluded as non-contract upstream implementation
artifacts. User-visible desktop/mobile behavior remains covered by the shared
workspace smoke tests and native qualification gate; no feature claim is made
from these exclusions.
