# Host access

Each host owns a separate private home. Keep it readable only by its operating
system account. The local CLI reads a per-run credential from the runtime directory.
On Unix, `pilsner daemon set-password` prompts twice without echo and writes
only a versioned verifier to the private host configuration. The verifier
uses PBKDF2-HMAC-SHA256, 600,000 iterations, a random 16-byte salt and a
32-byte derived key. At most four checks run concurrently, off the async
runtime. Changing or removing the password invalidates password sessions;
it does not revoke local-owner credentials, device grants or organization sessions.
The command rejects remote targets and inherited agent launch contexts.
If saving succeeds but live reload fails, fix the reported configuration
and reload or restart the daemon before assuming the change is in effect.

A loopback owner with the applicable profile-read and settings permissions
can manage model preferences, provider availability, agent profiles and idle
cleanup. Password and paired sessions receive no launch or profile data in
a configuration read. Owner projections omit provider command lines,
environment and password fields. Profile text can be sensitive. Model
visibility only curates the picker; execution still checks policy.

The local Devices screen uses the same verifier and owner-only configuration
lock. A password-authenticated visitor or organization login cannot change
this credential through the graphical RPC. A managed local owner also needs
policy-change authority. Only the authorization verb reaches policy.
The daemon checks authority again after hashing, compares both the running
and the saved verifier, and preserves unrelated pending edits without
applying them. Removing the verifier disables password access; it never
enables anonymous login. Disable remote access before removing the password.

An alternative external `passwordFile` must be an absolute path and contain
12–256 bytes after trimming trailing whitespace. Do not mix the two
password sources. After replacing the file, run `pilsner daemon reload`
to disconnect old password sessions even when the path has not changed.
The owner password authorizes host operations including file changes, terminal
creation and agent execution. Only grant it to users trusted with that host.
Direct production connections need TLS at a reverse proxy or a private network.
Do not expose the loopback endpoint directly to the Internet.

For standalone deployments, inject `PILSNER_DAEMON_PASSWORD` at launch with
the service manager. It follows the interactive password rules. The CLI
removes it before starting the runtime and passes only the derived verifier
to a background worker through a private pipe. Neither the launch password
nor its verifier is saved. The launch credential takes precedence over a
saved verifier or password file and cannot be edited through the app or CLI.
The saved sources remain mutually exclusive. A remote listener still needs
`allowRemote`. The CLI client uses `PILSNER_PASSWORD` only with a selected
remote target.

Reload preserves the active override. For rotation, give the new password
to an ordinary `daemon restart`; omission or invalid input leaves the
current worker running. A supervisor restart, including `--kill-terminals`,
retains the existing verifier and accepts no replacement password. To return
to the saved credential, stop the host then start without the override.
Use `passwordFile` instead when deployment secrets must not enter the service
manager's environment.

When the daemon serves the browser app, the launch hint uses the page's
own hostname and port. HTTPS pages always use a secure WebSocket.
A single `X-Forwarded-Proto: https` from a trusted immediate peer also
selects TLS. `X-Forwarded-Host` and `X-Forwarded-For` cannot change the
destination, hostname policy or access rights. The default trusts loopback
for the scheme hint. Set `trustedProxies` to an array of IPs, CIDRs or
named ranges (`loopback`, `linklocal`, `uniquelocal`), or an empty array
to disable forwarding. Reload applies changes. For standalone launches
`PILSNER_TRUSTED_PROXIES` takes precedence: a comma-separated list,
`off` (none) or `on` (all). Configure the proxy to replace client-supplied
scheme headers. Restart after replacing the served HTML entry point.

Password and paired-reader sessions cannot list or decide pending provider
requests. Their agent snapshots omit live request content. A controlled
Research review or Swarm action has separate workspace and device checks.
Organization sessions still require the configured provider approval policy.

Saved tool approvals require a local owner and private loopback listener.
An automatic approval checks the active turn's principal, workspace, agent,
provider and request against current permission rules. A password turn or
a prompt attributed to another agent cannot borrow the creator's grant.
Untrusted steering input queues separately. A withdrawn approval right
produces a decline, and the provider can only receive an allow-once decision.
Names from display strings, question text and raw arguments never identify
an approved tool. Policy values are private host data and do not appear in
agent directory entries. See protocol.md for supported callbacks.

The graphical question lookup requires a local owner connection, a
visible active agent and workspace, current read permissions and the same
pending request. Password clients and other sessions cannot use it. Only
an explicit action retrieves public questions. The SDK delivers them to
the matching caller only; the form displays plain text and clears on
disconnect or identity change. The host records the decision metadata
without saving question text, answers or native callback IDs. Providers
can still include supplied text in later conversation replies.

The packaged desktop serves its own renderer and attaches to the selected
local home. Only the main frame at that renderer's origin can ask for a
one-use ticket, and only for the verified numeric endpoint. The reusable
runtime credential stays outside the renderer. The host keeps ticket hashes
in memory and checks local authority again at redemption. A successful
connection has the owner's host privileges, so treat the packaged renderer
as trusted code. Custom renderer URLs never receive the ticket bridge.

Packaged local actions use the server identity pinned by the main process.
A loopback URL or a matching friendly host name alone does not establish
that a workspace can use local editors. The browser proxy is opt-in and
binds a partition to its owning window, a one-use ticket and a numeric
loopback destination allowlist. Losing the tunnel must not allow a direct
connection. On mobile, disabling a saved host is local and reversible;
revoking its grant on the owner invalidates the session and removes stale
workspace content from the active view.
On Unix, the helper marks inherited desktop descriptors close-on-exec
before starting a daemon, so the host cannot retain desktop control sockets.

Only a loopback owner session with current policy authority can generate a
pairing invitation from the Devices screen. A shared password, a paired
device or an organization login is insufficient. Issuance uses the running
host's configured relay and identity. Each invitation grants read-only
observation, expires after ten minutes and can be redeemed once. Treat it
as a secret even though the compatibility field is called `url`. The screen
keeps it in memory for explicit copy; closing the screen does not erase an
already copied value from the operating system clipboard or revoke it.
The QR image encodes this same invitation. It is generated locally and
only appears on request. Hide it before sharing the screen.

A local owner can paste an invitation or scan it on a supported device.
The daemon parses the invitation before contacting any relay. The preview
shows the proposed server ID and relay origin. Confirm these with the
issuer; the preview alone does not prove the peer's identity. One review
is retained per socket for at most two minutes. Confirmation spends the
review and authenticates the pinned peer. The device name is shared with
that peer; the label is local. Policy is checked before redemption and at
local commit. If the result is unclear, inspect the saved host directory
and the granting host's devices before retrying. Removing the local copy
does not revoke an already issued device grant on the other machine.

Opening paired history uses that exact saved grant. A nested hello cannot
bring its own credential. The receiving daemon applies its own device
policy to the requested method and the actual resource. The managing
socket owns the route; its ID alone gives another socket no access.
The Devices reader has no persistent conversation cache and interprets
remote messages as plain text. Revocation does not erase copies already
seen by a recipient.

The MCP server accepts a destination selector only on host-level reads.
A trusted agent or workspace launch cannot grant itself this selector.
The managing daemon requires a loopback owner, rechecks route policy
around the call and resolves an enabled registration before dialing.
The receiving daemon accepts only a fixed operation set under its device
grant and checks the resolved workspace and agent before returning data.
Remote discovery omits archived, internal and background records. Search
does not match user labels or private workspace annotations. Denials do
not forward policy diagnostics, native sessions or pairing credentials.

An idempotency key is not a resource grant. Creation observations and
replays check the caller's current workspace and agent access. A socket
disconnect releases observations but does not cancel accepted work.

Native Codex import requires local owner authentication on a loopback host.
The provider's saved working directory must match an active workspace,
or an active registered project root when creating a workspace. Creation
requires a separate workspace grant. The daemon checks policy before the
provider read and again before committing. An owner password alone does
not grant this access. The graphical failure response omits private
provider, storage and policy diagnostics.

Download links are bearer credentials. Exclude query strings from reverse
proxy logs. The host stores only token hashes and spends each grant on the
first admitted GET, even if the file or its authorization has changed.
A browser Origin, when sent, must match the requesting socket's Origin;
an ordinary attachment navigation can omit it. The host rechecks the
principal, password lease, active workspace, protected roots and file
identity and full SHA-256 digest before streaming. Each digest pass uses
a 64 KiB buffer and checks a 30-second deadline between reads. Password
rotation and host shutdown also stop
further reads. An already open file can still be edited by other processes.

Uploads are private to the host and authentication authority. Local-owner
and shared-password connections are distinct authorities. Organization
uploads also bind to the authenticated session; the receipt stores only
a derived owner digest. An in-progress transfer belongs to its physical
socket. Preview and attachment requests check the saved receipt, regular
file, permissions and SHA-256 without following links. Sharing a password
shares that authority. A device with unrestricted filesystem access is
outside this boundary.

Keep the Unix upload store private (0700 directories, 0600 files). It stops
accepting new receipts at 1,024 uploads or 256 MiB of payloads, including
staging directories left by interrupted publication. There is no automatic
eviction. Existing image reads and queued work remain available at the limit.
The offline owner command in [recovery](recovery.md) checks local database
references and validates the complete upload inventory before removal.
It does not expose paths, upload IDs, owners or content in the report.

Bundled skills are opt-in, local owner operations. Linux uses the daemon
account's `.agents/skills`, `.claude/skills` and `.gemini/config/skills`
roots. No request can substitute a provider root, URL or skill body. The
host checks anchored directories, a private marker with its server ID and
the saved content digest. A symlink, edited file, extra file or ownership
conflict blocks the affected change, including a confirmed removal. Reads
and startup never install skills. Restart affected provider sessions after
changing the catalog if the provider caches skill discovery.

A worktree isolates Git state; it does not isolate processes, files outside the
checkout or the network. The daemon controls workspace tool trust using its own
trustedWorkspaces list. Third-party application plugin installation is unsupported.
Hub claims require an explicit local workspace allowlist. Provider permissions and
capability support vary by adapter; never assume an unobserved event is approved.

The Hub login page accepts an organization approval key. The terminal never
receives that key. It receives a separate key for an explicit subset of the
approver's public scopes. A request expires after ten minutes, including
while awaiting collection. The server stores hashes of both codes and the
resulting credential. Approval and issuance each recheck the parent key.
Revocation of the parent also revokes its children in the same transaction.
Login code pages suppress referrers; omit query strings and request bodies
from proxy logs. Only the CLI's explicit Unix home stores the local bearer
credential in `hub-credentials.json` (0600 under a private directory).
`hub logout` removes a local login, not the corresponding server grant.
With `--disconnect-daemon` the command also checks the saved worker origin
under lock and revokes a matching worker before removing the login. Adding
`--force` skips remote revocation and reports a local-only warning.

The optional `daemons:enroll` scope permits registering a new worker for
selected workspace IDs in the issuer's organization. It does not authorize
revoking other workers. A worker credential is independent of the issuing
login after registration. A lost reply requires checking registration and
revoking the abandoned worker; another request cannot reveal its token.

The Unix connector and CLI share a private `hub-worker.json` under the
selected home, separate from `hub-credentials.json`. Before redemption it
contains a reservation without a token. Only after checking the worker's
identity and workspace set with Hub does the CLI publish the worker token.
The connector rechecks the local record before polling, invoking the CLI
and reporting results. A registration permits presence by default; running
jobs requires both a saved workspace grant and explicit local allowlists.
Provider modes may include owner-configured process arguments. The connector
requires exact local provider/setting pairs for explicit mode and thinking
choices. It also checks the stored agent's provider settings before sending
a continuation. Implicit defaults remain the responsibility of the local
provider profile. The upstream trigger catalog itself grants no permission.

The Devices screen sends no Hub request until the local owner checks the
registration. Enrollment uses the explicitly confirmed HTTPS origin
(HTTP only for loopback); later operations use the saved origin. Hub
requests disable redirects, automatic retries and ambient HTTP proxies.
A fresh observation authorizes one change on the same owner socket. The
daemon compares file identity, contents and authority under the registration
lock. Managed hosts require policy-change access. The workspace picker
uses the local directory, not a remote grant list. The daemon rechecks
each registration and workspace permission before publishing the initial
grant. A one-use operator token authorizes enrollment or an initial grant,
never both. The renderer never receives the saved worker credential.

Use a new empty home for import and inspect the dry-run exclusions first. Do not
put source homes, runtime data, logs, pairing links or installation credentials in Git.
