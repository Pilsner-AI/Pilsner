# Packaged desktop external links

The registered main frame can explicitly send links to the native opener.
Internal app links remain in the app. HTTP and HTTPS links go to the OS;
other supported schemes need affirmative consent. The app offers an option
to remember consent per profile and an action to clear it. Credentials in
URLs and schemes such as local files or inline scripts are refused.

The unpacked Linux/X11 fixture used an isolated `xdg-open` to record native
dispatch without opening real apps. It verified an HTTP(S) handoff, blocked
inputs, the real consent dialog's cancellation and remembered approval,
isolation across two profiles, persistence across restart, reset, and denial
for an unregistered window at the app origin. Nine inherited opener and
policy tests passed. Guest windows were not given native opener access.

Evidence: `desktop-opener.log` and `desktop-opener-unit.log` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`.
