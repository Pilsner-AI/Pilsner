# Distribution process evidence

The Pilsner distribution process is documented in `docs/release.md` and the
beta publication record in `docs/production-release.md`.

Checks completed on 2026-12-27:

- `python3 -B scripts/release_candidate_test.py` passed reproducible archive,
  mode, checksum, partial-evidence and unrelated-evidence cases.
- `python3 -B scripts/release_rehearsal_test.py` passed all six release
  preparation and changelog-scope scenarios.
- `curl -fsS -o /dev/null -w '%{http_code}\\n' https://pilsner.app/` returned
  `200`.
- GitHub release `v0.2.0-beta.2` is published as a prerelease with the Linux
  archive recorded in `docs/production-release.md`.

Historical Paseo release headings that describe its old version history or
heartbeat workflow are excluded from Pilsner's independent release process.
