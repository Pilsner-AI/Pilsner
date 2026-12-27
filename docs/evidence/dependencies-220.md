# Dependency review for the Linux candidate

Compared the private preview `93dfcb5e` with `fcbb7d57` and checked the
workspace lockfiles for version, origin, and integrity changes. The npm
change updates Axios 1.21.0 to 1.22.0 with a new SHA-512 integrity value
from registry.npmjs.org, removes proxy-from-env 2.1.0, and deduplicates
xmldom. No new package registry was introduced. Cargo adds filetime
0.2.30, pulldown-cmark 0.13.6 and tar 0.4.47; vt100 uses the checked-in
fork instead of a registry package.

On Linux x86_64, extracted `apps/workspace` from the exact Git object into
`release/npm-audit-220` on Meshify. Node 26.15.0 and npm 11.21.3 installed
2,291 packages using `npm ci --ignore-scripts --no-fund --no-audit`.
`npm audit signatures` verified 2,281 registry signatures and reported
414 packages with verified attestations. The lock SHA-256 before and after
installation was
`24cbb724adbb847fc9809b4115a87daa0ee388c3745ccd82e9da986d4feefd1f`.
See `/srv/meshify/.meshify-work/build/pilsner/evidence/npm-signatures-220.log`.

This verifies fetched packages, separate from native lifecycle script and
installer tests. Repeat on the final release commit if its locks differ.
