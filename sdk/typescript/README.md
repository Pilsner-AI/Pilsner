# TypeScript SDK

The Apache-2.0 TypeScript SDK is built from the pinned compatibility sources in
`apps/workspace/packages/client`, `apps/workspace/packages/protocol`, and
`apps/workspace/packages/relay`. Keeping their workspace links intact lets the
same client run in the browser, desktop, and native mobile apps.

From the repository root, run `npm --prefix apps/workspace run build:client`.
The build emits each package's JavaScript and type declarations in its local
`dist`. The internal `@getpaseo` names are the pinned compatibility imports;
this repository does not publish under those names.

Use the direct Pilsner daemon WebSocket at `ws://127.0.0.1:7878/ws` unless a
different daemon listen address is configured. The client supports the
Paseo-compatible hello and session envelopes and the daemon's advertised
feature gates.
