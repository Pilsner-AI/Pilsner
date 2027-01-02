# Distribution checks

The host, desktop, Expo app, management service, commercial tools and
Helm chart use the Pilsner release version. Keep upstream client and
protocol package versions independent for wire compatibility. The current
candidate line is `0.2.0-beta.3`; a version bump does not publish a build.

Native builds reserve slots 1 through 998 for numbered betas and 999
for stable. Android encodes the major, two-digit minor and patch,
three-digit slot and final ABI digit (0 universal, 1-4 F-Droid). This
allows installed betas to upgrade to stable across splits. Reject an
unrepresentable release before building, including any version code
above 2,100,000,000. The earlier iOS build numbering is unchanged.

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

For the first public source commit, run
`python3 -B scripts/community_repository.py EXPORT NEW_BARE_REPOSITORY --ref COMMIT`.
Use the exact exported directory and the immutable revision that passed
verification. The tool recomputes the manifest, checks every Git blob and
executable bit against the allowlisted source, and creates one root commit
in a fresh repository. It uses no private history, remote or credentials.
Inspect the one parentless commit and run `git fsck --strict` before
transferring it. Rehearse a fresh checkout with `git archive` into an empty
directory for the independent source check; the check excludes `.git`.
Publish subsequent snapshots as ordinary descendants of that public root,
without importing private commits or rewriting published history.

Keep management and managed-host artifacts separate. Do not ship commercial
billing, issuance, signing keys or operational records in any customer artifact.
Verify license notices and third-party attribution for each installer and image.
Check the packaged NOTICE for the Pilsner trademark attribution to MCP Capital
LLC. Use plain Pilsner in release notes, README files and product copy.
Leave trademark boilerplate and provider artwork inventories in the packaged
notices. Keep links to installation, changes and support easy to find.

Before a candidate, run python3 scripts/parity.py --release and close every
required gap. Require recovery and migration rehearsals, live integrations,
performance measurements, managed downgrade and reactivation,
payment lifecycle in test mode, supported native platforms, install/update
and rollback, documented operations, branding, price and legal approval.
Release manifests, production signatures and software publication are gated.
No development job publishes or charges customers.

Use `python3 scripts/release_candidate.py --release-dir ...` to package a
Linux candidate from a release-profile directory. The script keeps output under
the configured build directory, includes the required legal files, records the
SHA-256 manifest and reads the version from Cargo.toml. The operator removed
the 24-hour soak; crash recovery, migration and latency tests still apply.
A candidate is never marked publishable. For `--production`, the ledger must
be complete and each external qualification must name the current full commit,
set `status` to `pass` and `qualified` to true. Each required check in
`scripts/release_candidate.py:QUALIFICATIONS` names a local evidence file with
its SHA-256 digest and status. Native checks live under `platforms`. A stale
report, missing log, mismatched digest or unrelated commit cannot qualify the build.
The script writes a USTAR archive of the CLI, terminal worker, MCP, automation,
Hub, Hub connector, relay and four legal/readme files. It does not sign or
publish them. For installation, verified active paths and rollback, see
[signed Linux updates](signed-updates.md).

The public website has an independent release path. Follow
[the website export procedure](../commercial/site/README.md). Record the
Worker version and HTTPS checks in progress.md. To roll back, restore
a verified version compatible with the contact bindings. Preserve the
database and check receipt counts, Turnstile, mail configuration, sitemap,
analytics, assets and excluded paths. A website release does not authorize
publishing installers or connecting the billing service.

Use the [ACP release commands](evidence/acp-release-245.md) to compare the
app and Rust package recommendations and check the public registries. Run
the offline consistency check in every client build. A registry update is
a reviewed source change, separate from application builds.

When a stable or beta Pilsner release is public, run `scripts/public_downloads.py`
without GitHub credentials and pass the resulting file to the static exporter
with `--releases`. Compare every displayed hash with the signed distribution
record and an independent download. Before the first stable release, the
Stable view stays empty and only the Beta tab offers a prerelease. After
that, only a later beta line appears. Keep the previous Worker version and catalog together
for rollback. The automated catalog checks use synthetic packages that must
never be deployed; see [the website checks](../commercial/site/README.md).
