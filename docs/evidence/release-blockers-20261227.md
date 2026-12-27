# Current release blockers

Generated from `docs/parity.json` on 2026-12-27 at commit `d64009ba`.

## Parity rows

These rows remain `inventoried` and therefore keep `scripts/parity.py --release`
closed:

- `MOBILE-12F92BA2FD89` — iOS composer keyboard scenario. Requires an actual
  iOS simulator/device run of `composer-keyboard/ios.mjs`.
- `MOBILE-D60085C29D98` — Android pairing scenario. Existing Android runs cover
  owner guidance and clipboard pairing, but not a current-source QR generation
  and camera decode qualification.
- `WEB-31C214469EF0` — provider task list. Requires the complete browser file,
  including its real-provider Plan-mode scenario.
- `WEB-7791C8129C9E` — auto-archive after merge. Requires the complete real
  forge fixture and restore latch scenario. GitHub setup now passes with an
  all-scope installation token, but the Rust legacy worktree route rejects the
  unregistered cloned checkout; see
  `docs/evidence/github-real-fixture-limitation-20261227.md`.
- `WEB-9726ADAFC9C7` — Codex tool-call details. Requires the complete real
  provider browser scenario.
- `WEB-B52A45611EFB` — Codex out-of-band command. Requires the complete real
  provider browser scenario.
- `WEB-B5D48DC9BC9F` — Codex permission steer. Requires the complete real
  provider browser scenario.
- `DEPLOY-8BFFF76BB1B3` — upstream completion checklist. Pilsner's local
  rehearsal is verified, but the checklist includes native packaging and
  publication operations that have not run for this commit.

The full provider-task attempt is retained at
`/srv/meshify-work/build/pilsner/evidence/web-246/task-full.log`. All 13 cases
failed before a complete scenario result: one waited for the composer while
history was still loading, and the remaining cases hit isolated-provider
startup or agent-creation failures. It produced no qualifying evidence.

## Qualification categories

`release_candidate.py --production` also requires current-commit records for:

- Native: Linux x64 is locally exercised; Windows, macOS, iOS and Android
  release qualification records are not complete.
- External integration: Hub and identity fixtures pass locally, but a current
  external provider/webhook qualification record is missing.
- Commercial: sandbox billing and issuer journeys exist, but current-commit
  public endpoint, unattended collection and fulfillment qualification is
  missing.

No stable release tag or production artifact is published while these records
remain absent. The beta candidate archive is still reproducible and stored on
the Meshify volume.
