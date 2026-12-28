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

## Product boundary

Roam collaboration is coding-first: shared workspaces, comments, presence,
remote continuation, scoped actions, and recovery. Arbitrary generated apps such
as calendars, inboxes, and games are a later platform phase.

See the [security model](security.md), [protocol reference](protocol.md),
[self-hosting guide](https://pilsner.app/self-hosting), and
[enterprise guide](enterprise.md).
