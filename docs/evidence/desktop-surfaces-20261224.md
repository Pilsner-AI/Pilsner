# Desktop surface qualification

The Electron desktop host smoke passed under Xvfb with the Rust CLI built in
the guarded `bundle-evidence` slot. It exercised the desktop daemon manager,
local transport ticket bridge, package path handling, quit/restart lifecycle,
window ownership and project routing, including host restart, draft retention,
reload, reattachment, target refusal and separate profiles.

Raw output: `/srv/meshify/.meshify-work/build/pilsner/evidence/desktop-smoke-20261224.log`.
