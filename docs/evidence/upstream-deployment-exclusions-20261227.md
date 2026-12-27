# Upstream deployment exclusions

The frozen Paseo release guide contains two vendor-specific deployment
surfaces that are not part of Pilsner's independent distribution:

- **Mobile builds (EAS):** Pilsner's mobile release path is local Expo
  prebuild plus native Android/iOS qualification. This repository has no EAS
  account, EAS GitHub app, store credentials, or automatic store submission.
  The supported procedure is documented in `apps/mobile/README.md` and the
  native packages remain separately qualified.
- **npm Trusted Publishing setup:** Pilsner's SDK and protocol workspaces are
  private during the current release program and are distributed from the
  Community export. The Paseo `@getpaseo/*` npm publisher and its GitHub
  workflow are not shipped or configured for Pilsner.

These are upstream operational integrations rather than product behavior. The
Pilsner release process still validates local archives, checksums, legal files,
Community exports and signed-update rehearsals in `docs/release.md`.

Checked on 2026-12-27 against the frozen Paseo release guide and the current
Pilsner mobile and distribution documentation.
