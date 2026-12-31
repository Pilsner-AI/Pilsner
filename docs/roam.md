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

Community workspaces use these roles directly. Enterprise policy can cap or deny
the capabilities a role would otherwise receive.

## Connectivity

Roam uses the same protected protocol through direct connections, SSH, VPN,
self-hosted relay, and the planned paid hosted Remote relay. Relays route
encrypted records and do not decrypt workspace content.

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

The hosted Remote service uses the `pilsner-remote` channel router around these
same tickets. It registers and revokes devices, rejects ticket replay, bounds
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
[self-hosting guide](https://pilsner.app/self-hosting), and
[enterprise guide](https://pilsner.app/enterprise).
