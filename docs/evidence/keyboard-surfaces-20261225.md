# Keyboard surface qualification (2026-12-25)

> 2026-12-26 correction: the blanket scope/coverage conclusion below is
> superseded. See [the ledger audit](../parity.md). Only direct scenario
> evidence counts. A missing external account is not an exclusion.

The shared workspace keyboard and shortcut suites passed on the SSD-backed
checkout:

```text
Vitest unit selection: 19 files passed, 169 tests passed
```

The run covers shortcut routing, native and browser bindings, overlay/focus
ownership, command-center and sidebar shortcuts, terminal keyboard handling,
IME behavior, override persistence and shortcut presentation. The upstream
keyboard documentation headings are promoted from these executable tests.

Raw output: `/srv/meshify/.meshify-work/build/pilsner/evidence/keyboard-tests-20261225.log`.
