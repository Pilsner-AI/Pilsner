# Desktop window placement and native controls

The first bundled window restores its normal bounds and maximized preference
from the selected Pilsner profile. Geometry saves after moves and resizes
and again on close using an atomic replacement. Additional windows do not
overwrite the primary window's geometry. Missing, invalid, or off-screen
positions fall back to the current display. The desktop shows the window on
its first paint or, on Linux, at document load if there was no paint event.

The application menu routes reload and force reload to the selected
embedded browser when present. The zoom accelerators are suspended while
the focused window is recording a shortcut and are restored when its
renderer reloads. Terminal Copy and Paste are available through a scoped
native context menu. The app retains `app.pilsner.desktop` for package
and desktop identity, and distinct homes retain independent profiles.

The offline Linux/X11 package smoke checked the native `WM_CLASS`, saved
normal geometry while the window was open, and used physical XTest key
events to zoom, reload, reset, open and close a second window, select
workspace browser tabs, and force reload a browser guest. A full relaunch
restored the exact normal bounds. A concurrent second profile started with
its own state. Saved geometry from an absent display reopened within the
current work area. Eight Node tests also passed; maximized persistence
and placement across different work areas were checked with window fixtures.

The smoke used an unpacked distribution in an offline workstation sandbox.
No window manager was present in Xvfb, so it did not verify native
maximize/minimize or full-screen transitions. The terminal context menu,
installed desktop registration, Wayland, macOS, and Windows were not
qualified by this run.

Evidence in `/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`:
`desktop-native-state-final.log`, `desktop-native-state-unit.log`,
`desktop-native-state-navigation-recovery.log`, and
`desktop-native-state-regression-{windows,browser-inventory}.log`.
