# React DevTools bootstrap exclusion

Pilsner does not enable the upstream automatic React DevTools extension
bootstrap. That bootstrap downloads an external CRX at runtime, rewrites its
content scripts and grants file access. The packaged desktop product keeps
the browser and host surfaces deterministic and does not perform that
download or permission grant.

Existing desktop qualification confirms the decision and records the
remaining local browser-devtools behavior in `docs/evidence/desktop-229.md`.
