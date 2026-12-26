# Packaged browser popup and permission policy

Normal HTTP guest opens stay in the source workspace. Named, explicitly
sized, and POST-backed opens can use a real Electron popup only after the
source guest is registered. Popups reuse the guest session and remain tied
to the app window that owns that guest. The same navigation guards apply
to popup and guest frames. Internal application links select registered
application windows rather than focused guest popups.

The packaged shell installs the pinned permission policy on both session
types. Guest sessions can request full screen and sanitized clipboard
writes. Device, clipboard read, notification, and media permissions
remain denied. Application permissions require the trusted origin, a
registered window, and its main frame.

The offline Linux/X11 smoke exercised a named popup with opener messaging,
named reuse, self-close, guest storage, cross-origin navigation refusal,
and a POST form that reached the local fixture with its body intact.
It also checked guest clipboard write and read refusal, the registered
app's clipboard read, and absence of a native bridge in the popup.
The inherited window-open and permission suites passed 28 tests.

The Rust host does not implement the pinned browser tunnel ticket
and multiplexed data endpoint. This package keeps routed host partitions
disabled; it does not fall back to local traffic for a remote selection.
Native device integration, installed Chromium sandbox, and non-Linux
platforms were not qualified.

Logs: `desktop-browser-window-policy-final.log`,
`desktop-browser-window-policy-unit.log` and
`desktop-browser-policy-regression-*.log` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`.
