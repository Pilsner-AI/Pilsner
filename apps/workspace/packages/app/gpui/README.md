# Experimental Pilsner GPUI client

Pilsner's standard desktop client uses Electron. This experiment renders the
same React Native workspace through Fabric and the Rust GPUI renderer. It
uses V8 and connects to a separate Rust daemon. Building the JavaScript
bundle neither launches a daemon nor opens a window.

Adapted from [Paseo v0.21.3](https://github.com/getpaseo/paseo/tree/78ce8ef31e010c3aaa8045b946b644d2a57e6db1/packages/app/gpui)
under [Apache 2.0](../../../LICENSE). Pilsner changes the application identity,
storage, packaging, Metro checks and test setup. The generated
`NativePaseoDesktop` bridge and shared replica API retain their wire names.

## Install and check the bundle

Use the repository's pinned Node.js and npm. Run from the repository root,
using a fresh absolute output directory under your build volume. Install Git
as well as Node: the desktop project applies a small renderer patch at install.

```sh
npm --prefix apps/workspace ci
npm --prefix apps/workspace run build:app-deps
npm --prefix apps/workspace/packages/app/gpui ci
npm --prefix apps/workspace run test:gpui
npm --prefix apps/workspace run bundle:gpui -- /absolute/build/path/gpui-01
```

The independent npm project pins React Native 0.87.1 for the renderer. The
mobile app uses 0.86.3. Do not combine the lockfiles. Only the desktop Metro
configuration prioritizes `.gpui.*` over native, web and common sources.
Use these files for platform surfaces and `adapters/` for package redirects.
The shared window layout should resolve to the same source everywhere.

The pinned renderer uses the same Muda version for application, context and
tray menus. This removes its second menu backend and the GTK/GLib bindings
that backend brought into the desktop lockfile. The patch and its MIT notice
are in `desktop/react-native-gpui-menu.patch` and the adjacent `.LICENSE` file.
If npm lifecycle scripts are disabled, run this before building the native target:

```sh
npm --prefix apps/workspace/packages/app/gpui run patch:gpui-core
node apps/workspace/packages/app/gpui/desktop/patch-react-native-gpui.mjs --check
```

The installer verifies the renderer version and each affected file before and
after applying the patch. It is safe to run twice. If the check reports mixed
or unexpected files, reinstall with the pinned lockfile. Review and regenerate
the patch and checksums together when upgrading the renderer.

The production bundle command writes `pilsner.bundle`, `pilsner.map` and
`assets/`. It checks the source map for the GPUI viewport, the shared window
layout and accidental WebView imports. Keep the map private: it can contain
source text and local paths. The JS tests also cover file isolation, route
resolution, launcher symlinks and package icons. Native driver tests skip
without a configured executable or driver.

## Native target

The native crate in `desktop/` needs the generated `desktop/autolink` crate,
the matching React Native libraries and the pinned gpui-fast revision.
It also needs a Rust toolchain, CMake, Ninja, Clang and a graphical session.
Linux uses X11/Wayland, xkbcommon and Vulkan. The macOS configuration targets
15.0 or newer. The JavaScript checks do not compile or qualify this binary.

Use the app ID `app.pilsner.gpui` and application name `Pilsner`. The native
binary is `react-native-gpui-pilsner-gpui`; the Linux launcher is
`pilsner-gpui`. Set `RN_GPUI_BUNDLE` to the absolute path of the compiled
bundle when testing a development executable. Use a disposable client profile
and a separate Pilsner host with synthetic projects and a dynamic port. See
[workspace setup](../../../README.md) for daemon selection. Never reuse
another application's data or the developer's agent sessions.

- For WebSocket lifetime and encrypted relay fixtures set
  `PILSNER_GPUI_TEST_BINARY` to the absolute native executable path. They use
  loopback peers, a fresh data directory and a display.
- For driver tests provide `PILSNER_GPUI_TEST_URL` and
  `PILSNER_GPUI_TEST_TOKEN`. Use `PILSNER_GPUI_TEST_SCENE=appearance` or
  `markdown` only with the matching fixture bundle. Enter-to-send also
  requires an isolated test workspace and `PILSNER_GPUI_TEST_ALLOW_SEND=1`.
- On a Mac, check a test package with
  `node apps/workspace/packages/app/gpui/verify-macos-package.mjs "/Applications/Pilsner GPUI.app"`.
  Synthetic plist and icon checks do not verify a signed installation.

## Renderer constraints

`bootstrap.js` must load before the app or a fixture. V8 has no browser
globals by default. Install text encoding before the URL and web globals
so connection parsing and encrypted relay handshakes work. The Babel
plugin preserves runtime reads of `Platform.OS` in a production bundle.

Keep terminal cell geometry, IME, paste, selection and replay under test
before replacing the current terminal surface. Exercise split and unified
diffs, wrapping, large patches and inline review before shipping a native
painter. Native dialogs, clipboard, persistent drafts, focus, packaging,
startup time and memory still need measurements on each target OS.
