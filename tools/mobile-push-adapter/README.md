# Self-hosted mobile push adapter

This optional Unix service sends the fixed Pilsner alert to APNs
and FCM v1. Run it as the same OS user as the daemon. It has no hosted
service dependency beyond the selected delivery provider and, for FCM,
Google's OAuth token endpoint. Keep it off if you do not want remote push.

Build from the repository root with:

```sh
cargo build --locked --release --manifest-path tools/mobile-push-adapter/Cargo.toml
```

Set `PILSNER_HOME` to the absolute daemon profile and run the adapter with
the absolute path of an operator-owned JSON file. The daemon's `identity`
directory must already exist with mode 0700. Use a private operator
directory for the profile and provider key files; every file must be
owned by the daemon user and mode 0600. Do not put keys in the repository,
daemon config, shell arguments, logs or backup reports.

```json
{
  "apns": {
    "team_id": "TEAMID0000",
    "key_id": "KEYID00000",
    "topic": "example.operator.pilsner",
    "environment": "production",
    "key_file": "/private/operator/AuthKey.p8"
  },
  "fcm": {
    "project_id": "operator-project",
    "client_email": "pilsner@operator-project.iam.gserviceaccount.com",
    "key_file": "/private/operator/fcm-private-key.pem"
  }
}
```

Omit the provider block you do not use. For APNs, use an operator-controlled
Apple APNs provider key and a topic matching the installed app's bundle ID.
The adapter defaults to `production` for TestFlight and App Store builds.
Set `environment` to `sandbox` for a development-signed build whose signed
`aps-environment` entitlement is `development`. Use a separate daemon profile
for each environment: the adapter does not infer the endpoint from the token
or retry a rejected token at the other endpoint.
For FCM, use an authorized service account in your own Firebase project
with permission to send messages for that project. The FCM key file contains
the RSA PEM private key from that account, not the whole service account JSON.
Keep the service account's permissions limited to this job.

The adapter binds `identity/mobile-push-v2.sock` at mode 0600 and checks
the peer UID. Stop with SIGINT or SIGTERM; it removes its own socket.
After an unclean exit, confirm the adapter is stopped before removing its
stale socket. A second instance will refuse a socket already present.
Restart the adapter after rotating a key. Select
**Local adapter with receipts** in the daemon's mobile push settings
and opt in only the devices you intend to notify.

The socket accepts one version 2 JSON line and EOF, one token, a positive
attempt and a `push_` delivery ID. The title and body must match the fixed
generic message exactly. Other fields, user content and requests over 8 KiB
are rejected. A valid response is one line, then EOF, within nine seconds.
The service logs static startup failures only; provider response text,
token values, request IDs and notification content are never logged.

The adapter adds the same `pilsnerActivity` string (`"1"`) to every provider
message so a tap opens **Needs you** even when Android omits the display
text. No host, workspace, event type or deep link is supplied. The app
looks up current activity through its own authorized connections.

Accepted IDs are cached in memory for up to 24 hours, including across
attempts, and bound to the same token fingerprint. The cache is bounded
and returns `rate_limited` when full rather than dropping live receipts.
It cannot guarantee exactly-once delivery after a restart or an ambiguous
provider timeout. No attempt is automatically replayed by the HTTP client.

Tests use synthetic socket requests, provider responses and files. They do
not authorize, submit or deliver production messages.

See [physical device checks](physical-device-check.md) for the separate
operator qualification with a signed build and a real device.
