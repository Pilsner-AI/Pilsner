# Confirmed workspace archive with an active turn

The workspace confirm action stops the turns it listed before sending the
archive request. It uses the existing cancel and completion requests and
leaves the dirty-worktree force flag separate.

Chromium exercised both rejecting and accepting the running-turn
confirmation against the final production web export and Rust host.
Dismissal left the turn running; acceptance stopped it and removed the
workspace row. See `archive-app-browser-final.json` in
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-184`.
The project removal case has separate host behavior and is not credited
here. The app-wide type check still reports existing errors in the
navigation fixture and IndexedDB attachment test.
