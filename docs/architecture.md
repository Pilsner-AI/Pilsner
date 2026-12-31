# Runtime ownership

The desktop shell, browser and mobile UI share the inherited Expo components.
Presentation, gestures, browser accessibility and platform APIs still use
TypeScript and native platform code. The Rust engine in crates/client-engine
owns canonical timeline projection, cursor reconciliation, stream search and
workspace projections. The browser loads its wasm32-unknown-unknown build.
Electron uses a Node-API binding to the same engine, with sandboxed preload
calls and a separate engine instance for each window. Android and iOS use
an optional Expo module backed by a bounded Rust C interface. The Linux C and
JNI fixtures do not replace native platform qualification.

The Rust CLI and SDK speak authenticated host requests. The application also
speaks the pinned session protocol directly. Each WebSocket owns its watches,
terminal bridge, file subscriptions and negotiated capabilities. See protocol.md.
The server does not subscribe new clients globally.

The Rust daemon owns execution. It resolves registered workspaces and host
profiles, sends database work to one bounded SQLite writer and launches provider
actors. Provider requests, waiting queues and permission choices have distinct
identities. A provider permission is in memory only. A separate PTY worker can
survive a daemon restart. File and diff encoders use the registered root and
exclude the host home. Ranked search shares physical observation across aliases
while isolating conversation records by workspace. Indexes can be rebuilt.

Hub, the Hub connector, scheduler, MCP server and relay are separate Rust
programs. Ordinary local operation needs none of them. The relay forwards
protected records without endpoint decryption. Hub supports SQLite and
PostgreSQL; execution is limited to locally granted workspace targets.

The public source dependency graph terminates at the daemon access-policy trait.
The private managed host imports that interface and the independent management
workspace. Payment reconciliation and signing run separately. No customer host
requires an issuer process. See licensing.md for artifact boundaries.
