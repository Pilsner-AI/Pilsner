# Expanded browser smoke qualification (2026-12-25)

The passing Chromium smoke record covers five launch-critical journeys: scoped
Codex picker/history reload and workspace creation, project settings edits,
permission/question controls at desktop and phone widths, and GitHub/path
project onboarding. The smoke output is retained at
`/srv/meshify/.meshify-work/build/pilsner/evidence/ui-web-smokes-20261224.log`.

Only directly corresponding browser inventory rows are promoted here:
`onboarding.spec.ts`, `new-workspace-entry.spec.ts`,
`settings-navigation.spec.ts`, and `host-confirmation.spec.ts`. The remaining
upstream scenarios require their own fixture or native qualification.
