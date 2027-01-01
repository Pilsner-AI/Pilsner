# Mobile push adapter

## Enable the local adapter

On a local Unix host, open **Settings > Host > Daemon > Mobile notifications**.
Only the local owner can manage delivery. The default is **Off**. Changing
the delivery method clears queued sends and receipt lookups. The status row shows current
registrations, queued sends and recent outcomes. Refresh it
after a phone connects or an adapter configuration changes.

**Local adapter** hands generic alerts to an operator-owned Unix socket.
The adapter owns provider credentials and confirms any further delivery.
Pilsner does not send registrations or notifications through Expo.

**Local adapter with receipts** tracks each phone separately. Start the
[self-hosted APNs/FCM adapter](../tools/mobile-push-adapter/README.md) on
the host first. The delivery status counts acceptances and failures for
individual registrations, not notifications displayed on a phone. This
option appears only on hosts that support receipts.

The equivalent saved configuration sets `mobilePushDelivery` to a boolean
and `mobilePushTransport` to `socket` or `socketReceipts`. If a previous release was configured
for Expo, delivery stays off until the owner switches to the local adapter.
Reconnect the updated mobile app and open **Settings > Notifications**.
Under **Mobile delivery on this device**, allow notifications or open the
device settings if permission was blocked. If a host did not confirm
removal of an old registration, reconnect it and choose **Retry removal**.
Legacy registrations can be revoked but are never forwarded.
Managed and routed registrations remain unsupported.

Android background alerts require an app build with Firebase configuration
and an adapter authorized to send for that same Firebase project. If
**Android push setup** reports that background alerts are unavailable,
permission alone cannot enable them. Open **Needs you** to review
activity in the app.

## Match the adapter to the installed build

Use **Adapter setup > Open setup guide** in the host's Mobile notifications
settings to find the adapter instructions. The app changes the daemon's
delivery method; it does not install or start the adapter or provision
sending access. The adapter is an optional tool built from source on Unix.
Keep the adapter profile and any sending credentials on the host, outside
Pilsner's configuration.

- **Publisher build:** The Android package uses the publisher's Firebase
  project. Your own Firebase project cannot send to that installation.
  Delivery needs sender authorization for the publisher's project; the
  bundled client configuration and Play signing certificate do not grant it.
  For an Apple distribution, delivery similarly needs an APNs sender
  authorized for that exact app's bundle ID and environment. Do not ask for
  the publisher's private keys. If there is no authorized sender for your
  deployment, use **Needs you** in the app or use an operator-built app.
- **Operator build:** Build and sign the Android app with your own Firebase
  client configuration. Match the adapter's `fcm.project_id` to the project
  ID in that build and authorize its service account to send to that project.
  For your own Apple build, use a sender authorized for its bundle ID, set
  `apns.topic` to that ID, and use `sandbox` for a development entitlement or
  `production` for a production entitlement.

A successful device registration does not check sender authorization. In
**Host delivery: last 24 hours**, a provider refusal may mean a credential
or project mismatch. An Apple provider rejection may mean the topic or
environment does not match. Compare the installed build's configuration
with the adapter's settings before retrying. The status does not expose
tokens or provider response text, and a provider acceptance does not prove
the phone displayed the notification.

On the phone, **Settings > Notifications > Workflow reviews** is off by
default. Turn it on for Swarm approvals, evidence requests and Research
results awaiting Keep or Discard. Only a mobile owner connection with
access to **Needs you** can register for these alerts. Password access,
older hosts and older app versions do not opt in. The delivery method
on the host must also be enabled.

Several pending reviews of the same kind on a run share one unsent alert
per device. The host checks the current run and access again before sending.
Paused Swarms, archived workspaces and completed decisions no longer qualify.
An open session watching agent or terminal activity does not subscribe to
workflow reviews.

## Opening an alert

Tapping a generic alert opens **Needs you**. The app gets pending requests
and up to five recent workspaces per host from the current connection.
Only an authorized owner session can show the approval list. Other
connections can still open workspaces in their synchronized directory.
The alert does not identify the affected workspace or grant permission.

The bundled adapter adds one constant string, `pilsnerActivity: "1"`, next
to `aps` on Apple and in `message.data` on Android. Use this marker for
custom adapters too: a background tap can omit the notification text.
Older pushes with the original title and body still open the same screen
when the OS supplies both. Do not put server IDs or routes in a push.
The app ignores native taps older than 24 hours, missing a usable delivery
time, or more than five minutes ahead of the phone clock. Tapping an alert
for a removed host cannot reconnect it.

## Local adapter protocol


1. Run the adapter under the daemon's Unix account. Listen on the Unix stream
   socket `$PILSNER_HOME/identity/mobile-push.sock`. The directory must be
   private (mode `0700`); create it if it does not exist. Bind with an owner-only
   umask and set the socket to mode `0600`. Use a Pilsner home whose socket path
   fits your operating system's Unix socket path limit.
2. Select **Local adapter** on the host. If editing the saved configuration
   instead, reload the daemon configuration after saving it.
3. For each connection, read up to 320 KiB and require one complete
   newline-terminated UTF-8 JSON record followed by EOF. An empty connection
   means no remaining eligible registration. Reject unknown versions and do
   not log or retain raw tokens. Process and discard each batch promptly.

The record has this shape:

```json
{"version":1,"tokens":["fcm:synthetic-example"],"title":"Pilsner","body":"Open Pilsner to view activity."}
```

Route `apns:` tokens to Apple Push Notification service and `fcm:` tokens to
Firebase Cloud Messaging. Remove only the matching prefix. Apple token bytes
are encoded as lowercase hexadecimal; Android token data is case sensitive.
Reject unsupported token formats. Put any credentials in the
adapter's own configuration. The daemon checks the socket's owner and mode and
verifies that its peer runs under the same Unix account before sending data.

An agent or terminal alert may be eligible when an agent requests permission, fails or finishes,
or when a terminal needs input or finishes. A recent subscribed app suppresses
the handoff in favor of the existing in-app alert handling. The phone's master
switch and event preferences apply. Older phones without preferences receive
eligible events except agent errors and workflow reviews. The default explicit preferences allow
agent permissions, agent errors and terminal input requests. The adapter
receives generic text only: no prompts, output, resource IDs, paths, plugin
content or deep links. Managed and routed mobile sessions are not supported.

## Receipt protocol (version 2)

Use `$PILSNER_HOME/identity/mobile-push-v2.sock` with the same ownership
and permissions as version 1. A connection carries one device, one line
and EOF; an empty connection still means there is no eligible recipient.
There is no fallback to the version 1 socket.

```json
{"version":2,"deliveryId":"push_0123456789abcdef0123456789abcdef","attempt":1,"tokens":["fcm:synthetic-example"],"title":"Pilsner","body":"Open Pilsner to view activity."}
```

Reply with one newline-terminated JSON object and EOF within ten seconds,
using at most 1,024 bytes. Echo the delivery ID and attempt exactly.

```json
{"version":2,"deliveryId":"push_0123456789abcdef0123456789abcdef","attempt":1,"outcome":"accepted"}
```

Only `accepted` counts as provider acceptance. A definitive `invalid_device`
removes only the original matching registration. `invalid_credentials`
and `provider_rejected` leave it in place. `provider_unavailable`,
`rate_limited` and missing or invalid replies trigger bounded retries.
The delivery ID is stable across retries; the attempt number changes.
An adapter should deduplicate accepted IDs for 24 hours and never include
tokens, provider text, or additional fields in a reply.

## Delivery and recovery

The host snapshots eligible recipients when an event occurs and checks
authorization, preferences, presence, revocation and 48-hour registration
leases again before delivery. Each claim has a one-minute lease. A stale
sender cannot finish another sender's retry. The queue keeps at most 4,096
records and expires them after 24 hours. Each send has at most five attempts,
including crashes. Retry delays start at two seconds and double; rate limits
delay the next send by one minute. A timeout after provider handoff can still
produce a duplicate. Batches already handed off cannot be recalled.

Version 1 adapter success means the socket write completed. It does not prove
that Apple or Google accepted a notification, or that a phone displayed it.
The adapter must handle downstream failures and provider receipts. The host
outbox does not store raw device tokens or provider error text.

To verify the setup without sending anything, use a disposable local listener
that validates the record and counts batches without forwarding them.
