# Real GitHub fixture limitation

The current App installation can create organization repositories through the
GitHub REST API, but its installation token is restricted to the selected
`Pilsner-Private` repository for Git transport. The real auto-archive fixture
therefore cannot push or clone a newly created temporary repository and no
qualification is claimed for `auto-archive-after-merge.real.spec.ts`.

The fixture was hardened to honor `TMPDIR` on the Meshify volume and to use the
organization REST endpoint when `PILSNER_GITHUB_OWNER` is set. The attempted
run and cleanup logs are under
`/srv/meshify-work/build/pilsner/evidence/auto-archive-real-current-03.log`.
An installation with the temporary fixture repositories selected, or an
equivalent organization token with Git contents access, is required for the
live forge qualification.
