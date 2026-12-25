# Distribution checks

Work from a reviewed commit on main. The self-hosted jobs and their local Docker
wrappers are under .github/workflows and scripts/ci. They install dependencies
separately from the offline test stages. Use the pinned toolchains and the lockfile
of every independent workspace. A green local fixture is not evidence of an
authenticated vendor, native device or GitHub-hosted job.

Generate a fresh directory with python3 scripts/community.py OUTPUT --ref COMMIT.
Check SOURCE.sha256, inspect the allowlist, and build and run the exported checkout
without any private tree on the source path. scripts/ci/export.sh mounts the export
read-only. A separate fetch stage fills a fresh registry. The offline stage runs
tests/community_check.py to verify exact checksums, Cargo manifest locations, the
locked workspace build and tests, and the CLI and MCP journeys. To reproduce
locally, use a fresh build slot, run from the exported root, and set an absolute
CARGO_TARGET_DIR outside the export. The workstation launcher sets this for you.
Use Python 3.11+, Git and the Node and Rust versions pinned by
`.node-version` and `rust-toolchain.toml` on Linux:

    python3 -B tests/community_check.py

Run browser journeys separately against those binaries. Use a clean public
history, never the private branch history.

Keep management and managed-host artifacts separate. Do not ship commercial
billing, issuance, signing keys or operational records in any customer artifact.
Verify license notices and third-party attribution for each installer and image.

Before a candidate, run python3 scripts/parity.py --release and close every
required gap. Require recovery and migration rehearsals, live integrations,
performance and 24-hour stability evidence, managed downgrade and reactivation,
payment lifecycle in test mode, supported native platforms, install/update
and rollback, documented operations, branding, price and legal approval.
Release manifests, production signatures and software publication are gated.
No development job publishes or charges customers.

Use `python3 scripts/release_candidate.py --release-dir ...` to package a
Linux candidate from a release-profile directory. The script keeps output under
`/srv/meshify/.meshify-work`, includes the required legal files, records the
SHA-256 manifest and refuses `--production` while parity, stability, native,
external-integration or commercial evidence remains open.

The public website has an independent release path. Follow
[the website export procedure](../commercial/site/README.md). Record the
Worker version and HTTPS checks in progress.md. To roll back, restore
a verified version compatible with the contact bindings. Preserve the
database and check receipt counts, Turnstile, mail configuration, sitemap,
analytics, assets and excluded paths. A website release does not authorize
publishing installers or connecting the billing service.
