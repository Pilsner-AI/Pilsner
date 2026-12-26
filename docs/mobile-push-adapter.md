# Mobile push adapter

Pilsner can hand mobile alerts to a notification adapter you run on the same
Unix host. Delivery is off by default. The daemon never contacts a push service
or reads push service credentials. Your adapter owns delivery and any service
account it uses.

1. Run the adapter under the daemon's Unix account. Listen on the Unix stream
   socket `$PILSNER_HOME/identity/mobile-push.sock`. The directory must be
   private (mode `0700`); create it if it does not exist. Bind with an owner-only
   umask and set the socket to mode `0600`. Use a Pilsner home whose socket path
   fits your operating system's Unix socket path limit.
2. Add `"mobilePushDelivery": true` to the existing `config.json`. Reload the
   daemon configuration or restart the daemon. To stop dispatch, set the value
   to `false` and reload.
3. For each connection, read up to 320 KiB and require one complete
   newline-terminated UTF-8 JSON record followed by EOF. An empty connection
   means no remaining eligible registration. Reject unknown versions and do
   not log or retain raw tokens. Process and discard each batch promptly.

The record has this shape:

```json
{"version":1,"tokens":["ExpoPushToken[synthetic]"],"title":"Pilsner","body":"Open Pilsner to view activity."}
```

The tokens are for the adapter's delivery step only. Put any credentials in the
adapter's own configuration. The daemon checks the socket's owner and mode and
verifies that its peer runs under the same Unix account before sending data.

An alert may be eligible when an agent requests permission, fails or finishes,
or when a terminal needs input or finishes. A recent subscribed app suppresses
the handoff in favor of the existing in-app alert handling. The phone's master
switch and event preferences apply. Older phones without preferences receive
eligible events except agent errors. The default explicit preferences allow
agent permissions, agent errors and terminal input requests. The adapter
receives generic text only: no prompts, output, resource IDs, paths, plugin
content or deep links. Managed and routed mobile sessions are not supported.

Pilsner checks preferences, revocation and the 48-hour registration lease
before writing each batch. The daemon cannot recall a batch already received by
the adapter. Handoff is best effort, with one attempt at a time and at most one
attempt every two seconds. Events may be dropped during bursts, while the
adapter is unavailable, or when socket I/O times out. There is no durable
queue, delivery retry, or delivery confirmation.

To verify the setup without sending anything, use a disposable local listener
that validates the record and counts batches without forwarding them.
