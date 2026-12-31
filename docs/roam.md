# Pilsner Roam

Pilsner Roam is the collaboration layer for shared coding workspaces. A person,
an agent, and a teammate can observe the same workspace, timeline, Git changes,
terminal activity, and recovery state from the devices they are allowed to use.

## Roles

- **Viewer** can inspect workspace metadata, timelines, files, diffs, and presence.
- **Participant** can add comments, annotations, and drafts.
- **Editor** can perform explicitly permitted agent, Git, and terminal actions.
- **Admin** can manage members, invitations, roles, and revocation.
- **Agent** is a narrow service principal and cannot change membership or policy.

Workspaces use these roles by default. Enterprise policy can cap or deny
the capabilities a role would otherwise receive.

## Connectivity

Roam uses the same protected protocol through direct connections, SSH, VPN,
self-hosted relay, and the planned paid hosted Remote relay. Relays route
encrypted records and do not decrypt workspace content.

## Pair a device and choose its workspace role

1. On the owner host, open **Devices > Pair a device > Relay**. A regular
   invitation is for observation. To allow interactions, select **Review
   Interact access**, check the server and relay, then confirm. Send the
   one-use code privately or reveal the QR code to the receiving device.
2. Pair on the receiving device within ten minutes. Interact allows queued
   prompts where permitted; it does not assign a workspace role.
3. On the owner host, open **Share workspace > Paired device access**.
   Match the device name, pairing suffix and date. Review **Editor** or
   **Admin**, check the workspace and current role, then confirm.

On the paired device, **Relay access > View workspaces** opens the workspace
picker. Select **Open shared memory** to search promoted notes as an Editor.
An Admin can also choose **Export shared notes** and confirm **Export JSON**.
The file contains all promoted notes in that workspace, even with a search
active. It omits private notes, citations and source metadata. Larger exports
than 256 notes or 48 KiB of compact records are refused in full.

Use **Downgrade to Editor** to remove export access or **Review revocation**
to remove the workspace role. Removing a role leaves the device paired.
Revoke the pairing separately to remove host access. If another owner
changes the membership while you are reviewing it, refresh before retrying.

## Organization-backed membership API

The self-hosted Hub stores the same membership roles with organization and
workspace scope. The following endpoints require an organization bearer token:

- `GET /v1/organizations/{org}/workspaces/{workspace}/collaboration/members`
- `PUT /v1/organizations/{org}/workspaces/{workspace}/collaboration/members/{subject}`
- `DELETE /v1/organizations/{org}/workspaces/{workspace}/collaboration/members/{subject}`

Updates carry `expectedRevision`; stale writes return a conflict and cannot
silently overwrite another administrator's change. Revocation is durable and
every membership mutation appends an audit record. SQLite and PostgreSQL Hub
deployments use the same schema and migration version.

The `pilsner-remote` channel router uses these same tickets. It registers and
revokes devices, rejects ticket replay, bounds
per-channel queues and frame rates, and forwards opaque encrypted frames only.
It never parses or stores timeline, prompt, file, terminal, or provider content.

## Comments and scoped actions

Timeline, diff, file, and terminal comments are stored with an explicit anchor
and author. Editor and agent roles can submit `queue_prompt`, `steer`,
`terminal`, or `git` action requests. Every request is authorized against the
workspace membership, bounded to the requested agent, and recorded under its
idempotency key so reconnects return the original receipt instead of executing
the same collaboration request twice.
Invites are single-use and expire at redemption. Accepting one creates the
membership and its audit event in the same SQLite transaction; a second
redemption fails without creating another membership.

## Product boundary

Roam collaboration is coding-first: shared workspaces, comments, presence,
remote continuation, scoped actions, and recovery. Arbitrary generated apps such
as calendars, inboxes, and games are a later platform phase.

See the [security model](security.md), [protocol reference](protocol.md),
[Swarm guide](swarms.md) and [self-hosting guide](https://pilsner.app/self-hosting).
