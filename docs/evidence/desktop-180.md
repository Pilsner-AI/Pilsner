# Linux desktop release checks

The qualification built an unpacked Linux x64 application with
`electron-builder --linux --dir --publish never` and Electron 44.12.2.
It used the active Desktop launcher, the existing native projection addon,
and the four adjacent Rust binaries from `a6083bc3`. Build and execution ran through
the workstation launcher in the `desk180` slot. Electron used Xvfb/X11 and the
test-only Chromium sandbox override. Every test used isolated profiles and
loopback or synthetic services.

The active launcher now answers the renderer's sandbox and app log commands.
The log records startup and recovery events, is private to the profile, and
rolls over after 64 KiB. The bridge returns the current log's last 100 lines
to the app's registered main frame. It does not include daemon logs. The
sandbox diagnostic reports Chromium's launch configuration; it does not
measure the OS's runtime sandbox enforcement.

Focused Desktop Vitest coverage passed 380 tests, with one skip
(37 suites). The active launcher Node tests passed 16 more tests across
navigation, renderer routes, the stdio ticket bridge and window state.
The unfiltered legacy Desktop tree was not green: Vitest also picked up
Playwright specs and inherited tests that depend on the retired Node
CLI/server tree or legacy packaging metadata.

Two initial staging attempts exposed incompatible renderers. The older
checkout export called the retired Node daemon bootstrap API and never showed
its workspace list. The fresh plain web export started the Rust host but
selected the web fallback for the Browser pane, so it never attached a native
guest. Desktop packaging now builds its own renderer with
`PASEO_WEB_PLATFORM=electron`. A separate compatibility run using the previously
qualified Electron renderer passed browser inventory, ARIA observation and the
scoped tunnel. That package also verified real second-process project opens,
one-time route delivery to the correct window, and per-window native controls.

Raw logs are under `/srv/meshify/.meshify-work/build/pilsner/evidence`.
`desktop-180-unit-qualified.log` and `desktop-180-launcher-unit.log` record
the focused suites. The Node-API and Wasm projection comparison is
`desktop-180-projections.log`. The native fixtures use the
`desktop-180-fresh-` prefix. The Electron compatibility fixture logs are
`desktop-180-compat-browser-inventory-observe.log`,
`desktop-180-compat-browser-tunnel.log` and
`desktop-180-compat-sandbox-open-project.log`.

The native fixtures cover profile isolation and preference migration,
diagnostic authorization, log rollover, external protocol consent, native
notifications on a private D-Bus session, exact editor launch arguments, and
survival when the launcher closes either output pipe. The separate browser
profile checks cover storage, guest permissions, popup opener and POST
semantics, clipboard capture, and trusted keyboard delivery.

This work does not qualify a signed or installed release, Wayland, macOS,
Windows, a production Chromium sandbox, updater delivery, browser automation
beyond observation, or the retired upstream Node daemon and CLI installation
paths.
