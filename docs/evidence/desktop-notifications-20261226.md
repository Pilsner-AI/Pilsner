# Packaged desktop notifications

The packaged renderer can post native notifications through the registered
main frame. Notification clicks restore and focus the original window and
deliver the click payload there. An unregistered window cannot post even
when it loads the application origin.

The unpacked Linux/X11 smoke ran a freedesktop notification fixture on its
own D-Bus session. It verified delivery of the title, body and app icon,
click delivery to the originating window, and refusal of blank and
unregistered requests. It also verified persistence of the sound preference
and readback from another registered window. Desktop passes the preference to
Electron, but this Linux backend did not send the `suppress-sound` hint. OS
sound suppression and other desktop backends were not qualified.

The 19 inherited settings tests passed. Evidence: `desktop-notifications.log`
and `desktop-notifications-settings.log` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`.
