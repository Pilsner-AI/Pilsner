# Real-provider browser scope (2026-12-25)

Browser scenarios whose filenames end in `.real.spec.ts` require live vendor
accounts, provider CLIs, or external relay deployments. The release runner has
no customer credentials for those services, so these upstream test artifacts are
explicitly excluded from the Community parity ledger. Fixture-backed provider,
ACP, MCP, relay and browser smoke coverage remains required and is recorded in
the other evidence files. No live-provider behavior is claimed by this
exclusion.
