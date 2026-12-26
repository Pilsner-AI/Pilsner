# Desktop application links

The packaged Desktop accepts `pilsner://` application links and reads the
legacy `paseo://` form without registering it with the operating system.
It routes typed agent and workspace links and a fixed set of application
screens. It rejects unrelated origins, credentials, ports, query strings,
fragments, pairing links, and malformed path segments. CLI open flags
retain their separate new-window behavior.

A running instance routes a link to its focused window, or to the
requesting application window for links opened inside the UI. Each window
retains the latest link it receives while loading. Only the registered
trusted main frame of that window can tell the main process its listener
is ready. Reload and renderer loss clear readiness; a replacement
renderer can receive the pending link after subscribing.

On the isolated Linux/X11 unpacked package, the navigation smoke exercised a
cold settings link, real second-process workspace and agent opens with a
Rust daemon and synthetic provider, legacy in-app popups, direct internal
navigation, and inert invalid links. A fresh launch into an agent opened
its composer as the app reconnected. The smoke delayed the real app's
HTML response to show that two queued links
target only the focused window and that the latest wins. It then crashed the
renderer and exercised the Electron `open-url` callback while reloading.
The link landed only in the recovered window. Four Node tests passed for
route parsing, frame readiness, CLI routes, and the bundled origin. The
existing packaged window, host, and scoped browser inventory smokes also
passed with this launcher.

The tests used the offline workstation sandbox with the copied Electron
distribution's OS sandbox disabled. They do not qualify an installed
Chromium sandbox or native scheme registration on macOS or Windows.
The Linux test exercised the real process argv path; it invoked
`open-url` directly rather than installing an OS URL handler.

Evidence in `/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`:
`desktop-navigation-cold-agent.log`, `desktop-navigation-unit.log`, and
`desktop-navigation-regression-{host,windows,browser-inventory}.log`.
