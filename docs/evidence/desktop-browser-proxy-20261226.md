# Packaged local browser proxy

The Electron browser controller uses the app's verified daemon address
and server ID. The main process only accepts the matching numeric
loopback endpoint, and it asks one registered renderer for a one-use
Rust tunnel ticket. The requesting renderer owns that route; another
Desktop window cannot claim its partition or submit a ticket.

The Chromium partition uses a fixed SOCKS proxy with loopback bypass
disabled. It attaches only after the proxy is ready. When the Rust
tunnel is revoked the guest cannot connect directly, and the partition
will not accept another guest. Releasing the route or losing its owning
renderer closes the associated guests and proxy sockets.

The Linux/X11 smoke uses two temporary loopback HTTP fixtures: one
explicitly allowlisted and one unlisted. Packaged browser selection
loaded only the allowed fixture; the unlisted fixture received no
direct request. Guest storage stayed separate from the default profile.
A sibling window could not inspect or attach the owned partition.
Daemon shutdown and route release left the stale partition closed.
The proxy, mux, SOCKS, ownership and target suites passed 47 tests,
with one test skipped.

No remote host, arbitrary external destination, or installed Chromium
sandbox was exercised. Logs are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`:
`desktop-browser-tunnel-builder-verified-browser-tunnel.log`,
`desktop-browser-tunnel-builder-verified-browser-inventory.log`, and
`desktop-browser-tunnel-unit.log`.
