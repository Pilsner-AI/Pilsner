# Desktop window appearance and recovery

The active Desktop launcher now gives the window and its renderer the same
platform chrome mode. The inherited manager applies macOS title-bar controls
or frameless Linux/Windows chrome and handles trusted window actions.
Development builds can override the chrome mode and optionally stamp their
icon with a build label. Packaged apps preserve the package icon.

The packaged Linux smoke runs with the rebuilt launcher bundle in Xvfb.
It checks the actual X11 frameless property, renderer caption controls,
and that a caption button closes only its own window. It also checks that
X11 has an application icon and the package ignores a development stamp
label. See `desktop-188-window-appearance.log`.

The inherited compositor watchdog is registered on each window and is
macOS-only. The Linux fixture cannot reproduce the display wake stall or
qualify GPU recovery. It does not qualify the Windows chrome, macOS traffic
lights, or development icon rendering with ImageMagick.
