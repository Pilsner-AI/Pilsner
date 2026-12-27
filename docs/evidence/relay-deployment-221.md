# Self-hosted relay deployment recovery

The Pilsner paired Observe reader recovers a conversation after a temporary
relay outage. It keeps the selected conversation and shows a reconnecting
status. Recovery opens a fresh authorized route and replaces the bounded
projected transcript with the latest snapshot. The reader refreshes the latest
page while it is open; earlier history pages stay still. The retry window is
bounded. No prompt is queued or resent.

The browser connects only to its local viewer daemon. The viewer and owner use
the existing protected host-link transport through the customer's relay.
Authenticating each replacement route rechecks the same host identity and
scope. An authenticated revocation clears the conversation and stops retrying.
An Interact route, loss of the local owner session, and a closed view do not
trigger automatic recovery.

Run the Chromium regression against a fresh workspace export and the
`pilsner` executable with its sibling relay:

```bash
node apps/workspace/scripts/smoke-relay-deployment.mjs "$CARGO_TARGET_DIR/debug/pilsner"
```

The regression uses two temporary daemon homes, an isolated Chromium profile
and a local Rust relay. It checks review before approval, Observe-only access,
an actual relay process replacement on the same port, a running synthetic turn
that advances during the outage, fresh output without a click or duplicated
messages, no browser connection to the remote host, and immediate clearing on
owner revocation. The relay and host-link Rust tests and paired-route journey
also passed. Logs use the `relay-reconnect-221-` prefix in the workstation
evidence directory.

The pinned `WEB-F02CF63BF3DB` test uses a direct, relay-backed full chat with an
Elixir relay. This qualification exercises the Pilsner Observe transcript and
repeated scoped snapshots, with a Rust relay. It does not establish full chat
composer, push streaming, Elixir deployment, or public service parity.
