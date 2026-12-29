# Pilsner workspace

This standalone npm workspace adapts Paseo v0.21.3, commit
`78ce8ef31e010c3aaa8045b946b644d2a57e6db1` by Mohamed Boudra and contributors.
Inherited source and applicable licenses remain available here. See
[LICENSE](LICENSE) and individual package licenses. Third-party components
retain their original licenses. Pilsner modifications are identified in this
notice and the Git history: product assets and identity, separate app storage,
direct daemon defaults, workspace-scoped session discovery in the protocol,
client and import sheet, launcher/build glue, and removal of upstream update
and plugin execution paths.

Pilsner is a trademark of MCP Capital LLC. See the [distribution notice](../../NOTICE).

With the Node.js version in the repository's `.node-version` and its bundled npm, from the repository root:

```sh
npm --prefix apps/workspace ci
npm --prefix apps/workspace run build:web
npm --prefix apps/workspace run serve:web
```

Open http://127.0.0.1:8081. To use the Expo development server, run
`npm --prefix apps/workspace run web -- --host localhost --port 8081`. Browser
assets export to `packages/app/dist`; Expo telemetry and remote configuration
are disabled by the launcher.

The GUI probes the Rust daemon at `127.0.0.1:7878`. To target an isolated
daemon at a different endpoint, use the host connection UI or set
`EXPO_PUBLIC_PILSNER_DAEMON_ENDPOINT` when building the GUI. Enter the daemon's
authentication token when prompted. Use an absolute `host:port`, or the
daemon's supported TLS endpoint form. Test the resulting app with a separate
Pilsner daemon home.

The browser implementation uses the inherited workspace, agent, terminal,
Git, and settings views. Features depend on the daemon's RPC coverage.
This frontend does not execute server-supplied plugins. The pinned protocol
types and inert integration interfaces remain available for compatibility.

After exporting the web app, run the browser journey against a built Rust
daemon with `node apps/workspace/scripts/smoke-host.mjs /path/to/pilsner`.
The test needs Chrome and Python 3 (set `PILSNER_TEST_PYTHON` to an absolute
path if necessary). Use a short `TMPDIR` so the terminal worker's Unix socket
fits the system path limit. The fixture creates its own daemon home, uses
loopback only, and pauses a synthetic response while the browser reconnects.
It verifies the recovered history and a follow-up prompt without using a live
provider. Set `PILSNER_WEB_DIST` to point at a different export if needed.

The browser also uses the Rust WebAssembly engine for sidebar filtering,
status groups, project activity, and text search for workspaces and agents.
The browser supplies locale collation ranks so native and web order agree.
The TypeScript fallback remains in use on native, when Wasm is unavailable,
for project-grouped sidebars over 2,048 rows, for status or flat sidebars over
5,000 rows, and for change-request number queries. Status and flat views
transfer only changed positions between full projections.
The browser smoke test verifies that the actual sidebar and Command Center
invoke the Rust engine. The parity suite in
`packages/app/src/runtime/workspace-engine.test.ts` accepts
`PILSNER_TEST_WORKSPACE_WASM` (path to the built Wasm) and optionally
`PILSNER_PROFILE_WORKSPACE_WASM=1` to compare timings on synthetic workspaces.

After installing with `npm ci`, build the workspace libraries with
`npm run build:app-deps` and run
`npm run typecheck --workspace=@getpaseo/app` from this directory. The inherited
sync, plugin state, and MCP tests use local fixtures and a pinned development
SDK, so type checking does not require a Paseo daemon or an upstream source tree.
