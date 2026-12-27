# Desktop watchdog and diagnostics

The reference was Paseo 0.21.3 at
`78ce8ef31e010c3aaa8045b946b644d2a57e6db1`. Pilsner retains the pinned
macOS-only display wake watchdog. This change admits one frame probe at
a time and discards late results across hide, minimize, screen lock and
window closure. The focused Electron fixture verifies that a pending
probe does not overlap, a hidden window's old reply does not count
toward recovery, fresh stalled probes still hit the threshold, and the
window removes its power listeners.

A disposable Linux Electron 44.12.2 package from desktop-228 was repacked
with only the rebuilt launch features bundle. It did not register
macOS screen-lock hooks. It opened built-in Chromium DevTools with no
installed extension. This does not validate display sleep or GPU
recovery on macOS. The pinned automatic React DevTools extension
bootstrap only runs in unpackaged development. It downloads an
external extension, rewrites all-URL content scripts, and grants file
access. Pilsner does not enable that bootstrap.

Package startup preserved a disposable legacy `skill-selection.json`
byte for byte. The explicit Rust import denied a password-authenticated
session. For the local owner it mapped `paseo` to `pilsner` and dropped
the retired `paseo-plugin` selection. A second import did not overwrite
the stored selection. The original disposable profile remained intact.
This covers explicit import of bundled skills, not automatic migration
from a Paseo profile or installation of plugins.

Nine focused watchdog and legacy-selection tests passed. Evidence:
`/srv/meshify/.meshify-work/build/pilsner/evidence/desktop229/`
(`packaged.log`, `unit.log`, `package.sha256`). Nothing was published.
