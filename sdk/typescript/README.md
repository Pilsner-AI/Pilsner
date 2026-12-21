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

For a trusted native application running on the daemon machine, the
optional `localOwnerCredential` callback reads the current private
credential after each direct connection opens. Use an explicit numeric
loopback URL such as `ws://127.0.0.1:7878/ws` or `ws://[::1]:7878/ws`.
The SDK rejects combining this option with passwords, custom transports,
relay settings, or a different WebSocket destination. Keep credentials
out of browser code, URLs and logs. A password client can read a limited
configuration but cannot change owner settings.

An owner with a saved pairing can explicitly open another host. The child
uses the paired device grant; do not pass credentials to it. Use one stable
message ID for the original request and any manual retry on that same grant.

~~~ts
const peer = await client.hosts.client(serverId);
try {
  const page = await peer.agents.list({ scope: "active", page: { limit: 20 } });
  const selected = page.entries.find(({ agent }) => agent.id === agentId);
  if (selected && peer.canQueuePrompt) {
    await peer.agents.ref(agentId).send(text, { messageId, activeTurnBehavior: "queue" });
  }
} finally {
  await peer.dispose();
}
~~~

The send acknowledges durable admission. Use a projected timeline read
to check the result. A paired route cannot wait for completion via
`agent.run()`. Drop any displayed remote content when `peer.routeSignal`
aborts, and open a new view explicitly after a grant or connection change.

With an authenticated client, request
`agent.timeline.refetch({ direction: "tail", limit: 1, wholeTurns: true })`
for the latest complete turn. Backward reads expand the selected turn;
forward reads stay incremental. A single turn exceeding 4,096 active rows
or 8 MiB can return an explicit error. For a partial window, keep the
direction and cursor and request `wholeTurns: false` with a bounded limit.

The public integration fixtures use a disposable Rust daemon. From a
checkout with a built SDK, run each `tests/sdk_*_journey.py` with the CLI
executable and `apps/workspace/packages/client/dist/index.js` as arguments.
The terminal worker must be installed next to the CLI.
