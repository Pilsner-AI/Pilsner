# ACP release rehearsal

For DEPLOY-AF396196F43D, the release tool compared 14 npm and two PyPI
runner recipes with their public package metadata. Thirteen exact versions
had changed. The update ran on copies of the app catalog and Rust templates.
A second registry check found no drift. An independent comparison of the
two template sets confirmed that only the version selector changed on
each of those 13 commands. No package was installed or run by this tool.

The changes were then applied together. The generated host allowlist for
local executables was unchanged. All 24 app catalog and icon tests, 13 Rust
catalog tests and three release-tool tests passed. These include rejection
of floating pins, a stale app label, a missing Rust command, duplicate IDs,
a wrong package identity, a downgrade and an unavailable registry.
Representative vendor CLI journeys are tracked separately; the metadata
check cannot establish live behavior for every version.

From the repository root:

    npm --prefix apps/workspace run acp:version-drift
    npm --prefix apps/workspace run acp:version-drift:check
    npm --prefix apps/workspace run acp:version-drift:update

The first check is offline and runs in CI. The second checks registry
versions, and exits nonzero on drift. The last command rewrites both
recommendation catalogs; review their diff together and retest affected
providers before distributing changes. Existing provider profiles and
native executable paths are outside these templates.

Workstation evidence: acp-report-244.log, acp-update-244.log,
acp-check-245.log, acp-regression-245.log and catalog-build-245.log.
