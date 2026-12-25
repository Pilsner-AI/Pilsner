# UI and browser surface qualification

The four production Chromium smoke fixtures passed against the SSD-built Rust
daemon and the current web export: import-session/new-workspace, project
settings, permission/question controls at desktop and phone widths, and GitHub
project onboarding. This directly qualifies the two UI rows and three browser
rows currently marked implemented in `docs/parity.json`.

Raw output: `/srv/meshify/.meshify-work/build/pilsner/evidence/ui-web-smokes-20261224.log`.

The same production Chromium smokes directly exercise the owning screen
components for the new-workspace flow, GitHub project onboarding and the
workspace permission/question controls. Those screen rows are promoted only
for the tested web fixture paths; native desktop/mobile qualification remains
separate.

The corresponding browser journey rows for new-workspace creation, project
settings and add-project onboarding are also covered by those same smoke
flows and are promoted with their direct fixture evidence.
