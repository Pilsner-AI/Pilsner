# Packaged Linux desktop runtime boundaries

The reference was Paseo 0.21.3 at `78ce8ef31e010c3aaa8045b946b644d2a57e6db1`.
The Linux test used an isolated copy of the Electron 44.12.2 package from
[desktop-browser-210](desktop-browser-210.md), with the active Pilsner
main-process and preload code and rebuilt feature bundles in its ASAR.
The existing production renderer, Electron, and bundled Rust CLI were
retained. The binary and ASAR hashes are in `desktop-215/package.sha256`.

- Native replacement for the node entrypoint runner and launcher
  (`DESKTOP-0D16C92C069B`, `DESKTOP-A2F82ACC4F39`): the packaged program
  forwarded version output and invalid-command failure to the adjacent
  Rust CLI, even with a bad development override set. The desktop bridge
  launch preserved argument boundaries for paths containing spaces, and
  the daemon stayed running after the packaged renderer closed. In the
  original package the desktop profile resolved a relative `PILSNER_HOME`,
  but startup failed because the raw relative string was passed to the
  bridge. The fixed package used the same resolved home for the profile,
  bridge, and status reader. Its renderer connected to the expected
  runtime endpoint from an explicitly relative launch.
- External CLI (`DESKTOP-7988946D430F`): the packaged settings IPC returned
  the same text as `pilsner daemon status` for that home, including
  simultaneous requests, and refused argument overrides and an
  unregistered renderer. Paseo's general Node subprocess and JSON-error
  adapter is not part of this interface; lifecycle requests use the host
  interfaces rather than a renderer-supplied command line.
- Stamped icon (`DESKTOP-935339C4BCB5`): X11 reported a package window
  icon even with a development label set. The packaged profile did not
  create a stamp. The stamp unit cases passed, but this container did
  not have ImageMagick to qualify the actual development image output.
- Compositor watchdog (`DESKTOP-785CA437804D`): focused tests verified no
  probe or timer is registered off macOS and checked the recovery
  thresholds. Linux did not exercise display sleep or GPU recovery on
  macOS.
- Browser debugger service and IPC (`DESKTOP-640540382E8E`,
  `DESKTOP-A08A2E27CCF2`, `DESKTOP-B8B7F37B6FC8`): on a loopback
  page the packaged scope admitted snapshot, bounded waits, viewport
  screenshots, and opt-in trusted click. It accepted a native alert,
  dismissed a confirmation, refused concurrent clicks and requests
  outside the selected guest, and restored the guest after a workspace
  round trip. Arbitrary scripts and full-page captures were refused.
  This confirms the scoped replacement; it does not qualify the
  pinned service's wider command inventory. Electron 44 guest prompt
  and beforeunload limitations remained as recorded in desktop-browser-210.

Logs are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/desktop-215/`:
`relative-before.log`, `native-entry-fixed.log`,
`window-appearance.log`, `window-unit-offline.log`, and
`browser-click.log`. These are local checks; no package was published.
