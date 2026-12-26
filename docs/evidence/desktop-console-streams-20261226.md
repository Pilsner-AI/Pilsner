# Packaged desktop console streams

The bundled Desktop launcher uses the inherited console guard on stdout and
stderr. The guard ignores a closed output pipe (`EPIPE`) and surfaces other
stream errors.

The offline Linux/X11 package smoke closed each parent-side pipe, observed
the real `EPIPE` without handling it in the fixture, and confirmed that the
renderer could still call the main process after each error. Four unit tests
verified both streams independently, normal logging, and propagation of an
invalid descriptor (`EBADF`).

Evidence: `desktop-console-streams.log` and `desktop-console-streams-unit.log`
under `/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`.
This tested the unpacked Linux package; other platform launchers were not
tested.
