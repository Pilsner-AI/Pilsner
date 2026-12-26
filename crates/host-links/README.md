# Pilsner host links

The host-link library connects paired devices to Pilsner hosts over the v2
relay transport. It adds no listener to the daemon and makes no network
connection until an operator configures a relay and the caller starts
`RelayHost::serve`.

For a running loopback daemon configured with a Pilsner relay, run
`pilsner daemon pair --scope observe --ttl 600` as the local owner.
Use `interact` only for devices allowed to submit prompts. The default
lifetime is ten minutes. Transfer the single-use invitation privately
and provide it on standard input to `pilsner host add - --name Laptop`
on the other device. The command neither enables a relay nor changes
the saved host configuration.

For a terminal code use `pilsner daemon pair --scope observe --qr`.
Show it only to the intended recipient. Omit `--qr` to pipe an invitation
into another CLI. In Devices, choose **Add paired host** and paste the
invitation or use **Scan QR code** on supported native builds. Verify the
server ID and relay before confirming. Reviewing alone does not contact the
peer. Use **Check connection** to test a saved pairing. Disabling a pairing
stops new local requests. Forgetting it removes only this machine's copy;
revoke the device on the granting host to end the remote grant.

In **Devices**, expand the paired host and choose **View agents** to see
active agents. Select one to read recent conversation text, and use
**Refresh** for a new snapshot. Only an Interact pairing with a compatible
destination offers **Queue prompt**. Closing the view clears its text and
unsent draft without canceling a submitted turn.

For an explicit queue receipt from the CLI:

~~~sh
pilsner host send HOST AGENT "Review the last change" --message-id review-17
~~~

Choose a new ID per prompt. If the response is lost, reuse the exact ID,
agent and text on the same pairing. The receipt confirms admission, not
provider completion. An ID is local to one device grant. To check the
result after a grant change, inspect the agent before submitting new work.

- On a host, open `Owner::open(private_directory, server_id)` with its stable
  Pilsner server ID. Parse the chosen relay using `RelayEndpoint::parse` and
  run `RelayHost::new(owner.clone(), relay.clone()).serve(shutdown, handler)`.
  The async handler receives a `RequestContext` and validated `Operation`.
  `Operation::rpc()` supplies the fixed host method and its JSON parameters.
  Forward `RequestContext::key` to the host's operation receipt path.
- The local owner calls `owner.invite(&relay, scope, ttl)` and privately
  sends the returned token. It carries the relay route, expiry, host key
  and one-use secret. No remote operation creates invitations or grants.
  `owner.devices()` lists grants without secrets; `owner.revoke(device_id)`
  revokes one.
- On a device, open `Registry::open(private_directory)`, then call
  `registry.pair(&token, "device name").await`. The device name is visible
  to the granting host. Set a separate local destination label using
  `pilsner host pair --name DEVICE --label LABEL`, change it with
  `pilsner host label HOST LABEL`, or clear it with `pilsner host label HOST --clear`.
  `registry.connect(host_id).await` opens a fresh authenticated connection
  for `client.request(operation).await`. Re-pairing preserves any display
  label unless a new label is supplied, and the pinned key cannot change.
  `registry.remove(host_id)` forgets that local entry; use owner revocation
  to invalidate the device at the host.

`Registry::destinations` reads only the server ID, local label and recent
paired link observation. Enumeration neither creates a registry nor opens
any remote connection. A successful authenticated exchange reports
`recently_reachable`; a failed link attempt reports `recent_attempt_failed`.
These report evidence for up to 60 seconds and do not indicate an active
connection or claim the destination is offline. A new or re-paired grant
starts with no observation.

An invitation expires after its configured lifetime (one second to seven days,
at second resolution). Redeeming it consumes it and inserts the device grant
in one transaction. If the network drops after consumption, ask the owner
for a fresh token. Grant secrets are random bearer values; the host database
stores only their digests. The device registry stores the credential it needs
to reconnect. On Unix both stores require private directories and databases;
on Windows place them under the operator's ACL-protected profile. They are
not encrypted at rest by this library. Keep the owner database to preserve the
host key and grants across restarts.

Observe grants can read status, projects, workspaces, agents, and agent
timelines. Interact grants can also send prompts to existing agents. These are
host-wide scopes, so pair only devices allowed to read the host's work and,
for Interact, to direct its agents. The daemon handler controls the actual data
it returns. There is no generic RPC, shell, terminal, settings, credential
management, or host administration operation. Revocation is checked at every
request and closes idle connections on their next check. It does not cancel
work the host has already admitted. A disconnect or timeout never retries a
prompt automatically.

Application records use the relay's protected Noise NK transport with a
pinned host public key, followed by device authentication inside that channel.
TLS is required for non-loopback relays. The relay can see routing IDs, sizes
and timing, and can disrupt service, but does not receive the invitation
secret, the device grant, or request plaintext. This is a Pilsner device
protocol over the Paseo-compatible relay; it is not a replacement for Paseo's
pairing UI or an implementation of its daemon operation wire schema.

Integration tests start the actual relay on loopback and exercise two owners,
scope checks, concurrent redemption, expiry, wrong host keys, reconnect after
restart, and revocation; they use a synthetic host callback and no real device
or provider.


`pilsner host inspect HOST` reads the local registration without calling the
host. `pilsner host inspect HOST AGENT` still inspects an agent on the connected
host. To add a new registration, use
`pilsner host add - --name Laptop --label Build --meta region=west` and
supply the one-time invitation on standard input. Raw addresses and
passwords are not registration credentials. An existing registration is
never replaced by `add`. Use `pair` explicitly to refresh a grant.
Only one add or pair can redeem an invitation in this local registry
at once. If another is in progress, retry with the unused invitation.
If the redeeming process lost its reply, inspect both sides before retrying.

To edit the local registration, use
`pilsner host update HOST --label "Build host" --meta region=west --remove-meta old`.
Repeat either metadata flag for more keys. An empty label clears it; an empty
metadata value stores an empty string. These changes leave pairing and grants
in place. Metadata is local text, not a place to store passwords or tokens.

Use `pilsner host update HOST --connection - --name Laptop` to renew a grant.
Provide the fresh invitation on standard input. The server ID, relay, host key
and scope must match. To move a registration to a *different* server ID,
verify the new host's invitation privately and add `--replace-identity`.
This requires a new grant of the same scope. The destination must not already
be registered, and the original registration must be enabled. The new host ID
replaces the old ID in the local directory; the label and metadata stay local.
This does not revoke the old grant. Revoke it on the original host separately.
Use a separate command to change the label or metadata. A changed key on the
same server ID still requires forgetting and independently pairing that host.

`pilsner host disable HOST` keeps the local registration visible and blocks new
outbound attempts. `pilsner host enable HOST` reuses its existing grant and
settings. These commands affect this local registry; they do not revoke grants
on the other host or cancel work already admitted. `pilsner host rm HOST`
removes the local registration and prints the removed details.
