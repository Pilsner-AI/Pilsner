# Project removal confirmation eligibility

Project Settings checks that every participating host supports project
removal before opening its confirmation. If a host does not support the
action, the existing explanatory toast appears without soliciting a
destructive decision. Capability is checked again after confirmation,
and a second invocation cannot open another dialog while the first
one is pending.

All seven Project Settings Chromium component cases passed, including
the unsupported-host case. See `project-removal-browser.log` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-184`.
The Rust host's empty-registration-only deletion policy stays in
place; the nonempty project removal parity case remains open.
