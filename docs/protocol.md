# Host contracts

Connect to /ws and begin within 15 seconds with a version 1 hello, a
nonempty clientId and a clientType (mobile, browser, cli, mcp or hub).
Development clients use a localCredential or password auth payload. An official
managed host can accept an organization session. The first successful response
is a session frame whose message is status with payload.status = server_info.
Send only features negotiated on that specific socket. The host caps logical
output at 64 MiB before compression and applies its ten-second send timeout
to the entire ordinary response. Direct WebSocket input is limited to
100 MiB per frame, assembled message and inflated result.

Hello and the first server_info are always plain text. A direct connection
may offer `binary_chunking_v1: true` and `frame_codecs: ["deflate-raw"]`
independently. The host advertises `binaryChunkingV1` and `frameCodecs`
under features. When both peers support chunking, the direct transport emits
physical messages up to 512 KiB. With the codec selected, a message of
at least 1,024 bytes can be compressed if the result including its header
is smaller. Stateless raw DEFLATE applies once to the logical message
before splitting it. A codec-only connection receives a single envelope.

An envelope begins with bytes `0x31, 1, kind, flags`. Kind 0 is UTF-8 JSON;
kind 1 is binary. Flag bits 1, 2 and 4 mean start, end and encoded,
respectively. Nonempty parts of one message must be consecutive with the
same kind and encoding. WebSocket control frames remain independent.
Unnegotiated or malformed envelopes close that physical connection with
1002. Decoding rejects incomplete streams and trailing bytes. No transport
state is inherited by another socket, including one with the same client ID.

As in the two pinned hosts, a positive integer protocolVersion offers the
v1 handshake. The server reports version 1. Invalid or repeated hellos close
with 4002, a timeout with 4001, an incompatible version with 4003 and denied
admission with 4401. Legacy clients without auth or a rejection capability
receive only the close. Other clients receive hello.rejected first, with
open-ended reasons only if evolvable_hello_rejection was advertised. A
protocol mismatch never advertises password authentication as a remedy.
See client-connection.md for the SDK contract.

On a loopback listener, a CLI connection authenticated with the runtime
credential can negotiate `pilsnerDesktopTickets`. A correlated Pilsner request
with action `desktop.ticket` returns one ticket for a browser hello using
`auth.kind = localCredential`. A ticket is single-use and expires after 15
seconds. There are at most 32 outstanding per daemon. The host still applies
connect policy and checks that the local authority has not changed. The
browser session cannot issue tickets. Reloads and reconnects request new ones.

On a local Unix owner socket, `pilsnerDaemonSettings` advertises a limited
`set_daemon_config_request`. Submit a nonempty patch under `config` with
`agentProfiles`, `idleRuntimeCleanup` or `providers` keyed by known ID.
Only `enabled`, `shownModels` and `additionalModels` are writable per provider.
Success returns the current sanitized view, also available through
`get_daemon_config_request`. A `config_conflict` means the saved editable
fields changed externally: inspect and reload before retrying. A busy request
has not been admitted. Read again after a disconnect. Subscribe explicitly
to `status.daemon_config_changed` for owner updates and
`providers_snapshot_update` for cached catalogs. If a provider edit overtakes
an active inventory read, retry that read against the new catalog.

Negotiate `all_providers: true` to receive arbitrary provider names. Both
frozen releases also enable this for app versions starting at 0.1.45
(including prereleases). Older and unversioned clients without the capability
see only Claude, Codex and OpenCode in the catalog and agent directory.
Filtering precedes sorting, search, pagination and catalog hashing. Switching
views requires a new page cursor or directory snapshot. This is a display
compatibility rule; policy checks still apply independently.

The graphical client sends the bundled protocol revision as the numeric part
of `hello.appVersion` and the Pilsner version as a suffix, for example
`0.21.3-pilsner.0.1.0`. Older hosts compare only that numeric part. Sending
the independent product version alone caused them to hide custom providers
and drop their tabs on reconnect. Pilsner's device list displays the product
version. The UI and update checks use the packaged product version directly.

Owner-defined modes may include an optional `icon` name (1-64 ASCII
letters, digits, underscores or hyphens, starting with a letter).
With `custom_mode_icons`, this name is preserved. Other clients receive
`ShieldCheck` for unfamiliar names. The three other legacy names are
`ShieldAlert`, `ShieldOff` and `ShieldQuestionMark`. An omitted icon
remains absent. Each icon vocabulary has its own catalog hash.

A loopback owner advertising `pilsnerShutdownKeepTerminals` accepts
`shutdown_server_request` with explicit `keepTerminals:true`.
The correlated `shutdown_requested` status includes the authenticated
hello's client ID. Acknowledgement is not verification of process exit.
On a Unix background worker, an authorized loopback owner also receives
`pilsnerRestartKeepTerminals`. Send `restart_server_request` with no
`killTerminals` or explicit false. The correlated `restart_requested`
status echoes a nonblank reason (at most 512 bytes, no control characters).
Use `daemonStatusRpc` to compare the verified server ID and PID before and
after reconnect. An acknowledgement alone does not mean a replacement is
ready. The local supervisor keeps the original endpoint, rotates the local
credential and preserves the independent terminal worker by default.

When the same connection advertises `terminalsSurviveRestart`, an explicit
`killTerminals:true` restarts with terminal closure. Omitting `keepTerminals`
or setting it false on shutdown also requests closure. Unsupervised hosts
refuse these operations. A supported worker freezes creation, script launch
and conflicting closes on one authenticated connection for up to ten seconds.
An abandoned reservation closes nothing. The host validates every binding
and permission, records the intent and rechecks the frozen roster and
the worker's private registration, socket and marker before committing over
that same connection. Its nine-second submission budget starts before
the prepare request. A failed recheck may remove only the new, unsubmitted
receipt for this reservation. The successful
response follows direct child reaping and worker registration removal.
`terminal_cleanup_unavailable` means preparation failed;
`terminal_cleanup_unconfirmed` means the caller must inspect worker state.
Read `terminalCleanupUnconfirmed` on an authorized status request. There is
no automatic repeat after a lost reply. See recovery.md.

A timeline response can include `pilsnerLiveAssistantSeq` when the latest
row of the same active snapshot is an assistant delta. Only move the last
recovered assistant into the streaming view when epoch, window maximum,
end cursor, applied cursor and row sequence agree. Ignore it on older or
partial pages, or when a live overlay already exists. It never advances
the cursor, changes stored text or declares a turn complete.

`close_items_request` accepts up to 64 total agent and terminal IDs,
one outstanding selection per socket. One attempt per unique ID yields
results in input order. Only successfully archived agents appear; each
requested terminal has a success flag. Missing or disallowed agents,
active turns and unresolved rewinds are not archived. Terminal identity
must resolve to the active workspace. Refresh the directory after partial
failure or a lost acknowledgement before attempting another close.

Desktop main launches `pilsner daemon desktop-bridge` with piped stdin/stdout.
The ready frame identifies the server, numeric listener, daemon PID and whether
the helper started it. The only request is a JSON line with `type: "ticket"`
and a positive safe-integer `id`. Replies echo that ID. A `ticket` admits one
connection and `error` means no grant was issued. An `endpoint` reply with
`serverId`, `listen` and `pid` reports a verified move of the original host.
It contains no grant. Discard requests for the old address and obtain a new
ticket only after selecting the new listener. Reattachment does not start a
stopped host. Closing stdin stops the helper and leaves a running host alone.

With `projectAdd` and `stableProjectIdentity`, `project.add.request` registers
an existing `cwd` and returns a project descriptor without opening a workspace.
`open_project_request` returns an exact active local checkout or creates one;
it never chooses an archived or ambiguous match. Aliases resolve to one
canonical path, but a repository subdirectory is distinct from its parent.
Neither operation starts a provider, runs scripts or grants workspace trust.

On a loopback host a local owner can use `directory_suggestions_request`
without a cwd to find folders before the first project exists. A bare name
is a fuzzy search under the user's home; `~`, `~/parent/` and rooted
prefixes browse one level. Blank input returns nothing. The directory-only
search skips links, hidden folders, dependency/build trees and daemon state,
never indexes file contents and rechecks project policy before replying.
It visits at most 2,048 folders and 20,000 entries within a 250 ms scan
budget. Other principals and workspace searches use the registered index.

Use `project.delete` with an exact `projectId` or the graphical
`project.remove.request` without a plan to remove an empty registration.
This requires a local owner and a loopback listener. Any workspace,
including an archived one, prevents this unplanned removal. Unsettled checkout creation also
blocks removal until reconciled. A successful response identifies the
project and has an empty `removedWorkspaceIds` list. A retry cannot
remove a new registration at the same path. Subscribers that observed
the project receive a sequenced `project.update` with `kind: "remove"`;
older cursors can learn the removal at the next directory sync.

For a populated project, preview `project.remove.preview.request` and
confirm the returned plan with `project.remove.request`. The host rejects
changed membership and archives the confirmed work without deleting files.
Adding the path again preserves project identity; restoring a workspace
recovers that project's linked history.

`projectCreateDirectory` enables `project.create_directory.request` with
`parentPath` and one plain `name`. The parent must already exist and cannot
contain symlinks. Only the requested child is created. Supply a unique
`requestId` of at most 256 bytes and reuse it to retrieve a lost reply.
Creation is journaled before touching disk; an interrupted, unconfirmed
creation returns `registration_failed` and requires inspection. A new request
against an existing child returns `directory_exists`. The daemon rechecks
current authorization even for completed receipts.

`workspaceGithubRepositorySearch` advertises the GitHub picker when cloning
is supported, the host has enabled forge networking and configured `gh`,
and the session can inspect both projects and the host's forge account.
Organization and paired-device sessions cannot browse that account.
Send `workspace.github.search_repositories.request` with `requestId`,
`query` (up to 512 bytes; empty for recent repositories) and optional
`limit` (1–50, default 20). The corresponding `.response` includes
`repositories`, `available`, `error` and a status of `success`, `unavailable`,
`unauthenticated` or `error`. Invalid, denied and busy requests get
`rpc_error`. At most four searches run concurrently on a host. A changed
forge configuration or revoked authority invalidates an in-flight result.
Selecting an entry supplies its `cloneUrl` to the separate clone operation.

`projectGithubClone` advertises `project.github.clone.request`. Send
`repo`, `targetDirectory`, `requestId` and, for an owner/name shorthand,
`cloneProtocol` (`https` or `ssh`). GitHub HTTPS, SCP-style SSH, SSH URLs
and the ssh.github.com port 443 SSH form also work. This implementation
accepts only GitHub remotes; embedded access tokens and filesystem paths
are invalid. `project.github.clone.response` has the normalized repository,
checkout path, project descriptor and nullable error. The equivalent keyed
CLI RPC `project.clone` returns `repo`, `checkoutPath`, `projectId` and
`projectName`. The graphical key is the request ID. Reusing either key
with a changed destination or remote is rejected.

The daemon checks the destination and policy before creating parent
directories. It runs up to two noninteractive Git clones at once, each
with a five-minute deadline. Missing parents are created without following
links. A sibling directory is published with an atomic no-replace rename,
then registered with no workspace, setup or provider launch. A closing
socket does not cancel the operation. A normal host stop interrupts Git
and records that outcome. An unconfirmed receipt after a crash never
replays Git automatically. Inspect the target and any remaining private
`.pilsner-clone-*` directory before choosing how to recover. Only Linux
has been exercised. Hosts without the required directory operations omit
the capability.

`read_project_config_request` accepts an absolute registered `repoRoot`.
`write_project_config_request` additionally takes the full raw `config` and
an explicit `expectedRevision` (null only for an absent file). Both replies
return a correlated result with the canonical root and either a typed error
or the raw config and revision. Preserve the fractional millisecond component
of `mtimeMs`. On `stale_project_config`, reload before retrying. The optional
`hasUncommittedWorktreeSetupChanges` compares setup commands with a pinned
HEAD only when Git inspection is allowed and the comparison succeeds.

With `projectCustomIcon`, use `project.icon.get.request` with `projectId` or
`project.icon.set.request` with the same ID and `source` of
`{"type":"upload","data":"<base64>"}` or `{"type":"automatic"}`.
The host never fetches an image URL. Permission and project registration
are checked independently of client hints. Legacy `project_icon_request`
accepts an active registered root and discovers a repository image even if
a custom icon is set. Custom project changes send a revision fingerprint
in the directory update; clients fetch the actual bytes separately.
Automatic revisions are `automatic:` plus the SHA-256 of MIME type, a zero
byte and the base64 data, or `automatic:none:v1` for no image. Listing
projects refreshes a socket's observations. A project-ID download uses
the matching observation, while a legacy root lookup reads the current
file. The per-socket budget is 128 automatic scans and 1 MiB of encoded
images. Beyond it, descriptors may omit the revision and downloads read live.

Icons are square PNG, JPEG, GIF, WebP or supported ICO images up to 1024
pixels per side. Uploads are limited to 512 KiB and automatic files to 32
KiB. Unsupported images include SVG, APNG, animated WebP and some ICO
variants. Automatic discovery skips links, special files and invalid
candidates. No request changes repository files.

When the host advertises `workspaceMarkUnread`, send a correlated
`workspace.mark_unread.request` with a single `workspaceId`. The host marks
the most recently updated eligible read foreground root agent and returns
`markedAgentId`. A workspace with no eligible agent returns an error.
Manual marks survive restart. Starting another turn clears the previous mark.

`workspace.clear_attention.request` accepts one workspace ID or a batch
of up to 128. Inspect each entry in `results` on a partial failure. A clear
affects only that workspace, even where several share the same checkout.
The legacy `clear_agent_attention` accepts one `agentId` or an array. A
missing agent invalidates the entire legacy batch without a reply. Omit
`requestId` for fire-and-forget; otherwise the response includes live
snapshots. Neither operation dismisses an outstanding provider permission.

Finished and explicitly stopped foreground turns mark the agent unread;
errors report reason `error`. Dismissing an error clears the workspace badge
but retains the agent's error status. A ready follow-up suppresses an interim
finish; withdrawing the final follow-up restores that completion.

Subscribe to `agent_attention_required` via `session.events.set_subscription.request`.
Only subscriptions with `notifications: true` participate in alert selection.
Send `client_heartbeat` with an RFC 3339 `lastActivityAt`, `appVisible` and
`focusedAgentId`. Within the three-minute presence window a visible focused
subscriber suppresses the alert. Otherwise at most one subscription on the
most recently active eligible socket receives `shouldNotify: true`.
Older timeline clients receive `attention_required` in the agent stream.
Manual unread changes update directories without sending alerts.

The host advertises `terminal-grapheme-widths` only when the installed worker
can provide those widths. An existing worker that predates that handshake
keeps its session and legacy layout. A capability query never starts a worker.
The Rust terminal and bridge use the same xterm-derived grapheme transition
table for streamed text and snapshots, including a cluster split across reads.

The terminal worker can negotiate `terminal_activity_capability`. It reports
explicit activity without inspecting shell output. A transition from working
to idle sets `finished`; a request for input sets `needs_input`. An ordinary
shell without reports has no activity. Workspace status uses the highest
priority among its agents and bound terminals before paging. A workspace
clear removes finished terminal badges only; a visible heartbeat with the
focused terminal ID dismisses either reason. Modern sockets subscribe to
`terminal_attention_required`; legacy sockets need a matching terminal
directory subscription. A daemon reattaches to the surviving worker's
inventory without replaying old alerts.

When the host advertises `projectSuggestions`, a local owner can request
`project.suggestions.request` with a request ID, optional `providers`,
RFC 3339 `since` (default: 30 days ago) and `limit` (1-100, default 20).
The response lists unregistered roots by last activity. The Unix source is
an operator-supplied checkpointed Codex thread index. Only indexed metadata
from at most 500 recent rows is considered, so session counts describe the
sample. There is no implicit provider scan. Project policy is checked before
collection and again before publishing results.

With `daemonConfigReload`, send `daemon.config.reload.request` with a
request ID. The matching response lists `appliedPaths`, `restartRequiredPaths`
and `overrideControlledPaths`. Policy or validation failures use a correlated
`rpc_error` with `access_denied` or `handler_error`. Both protocols check the
same `reload` policy. The Pilsner RPC adds these arrays to its
`{"reloaded":true}` response only with `pilsnerReloadReport` and
`{"details":true}`. Reports contain setting names, never saved values.

Pilsner keeps the original listener, remote allowance and relay address
until restart. A saved difference stays in the restart list until it is
reverted or the daemon restarts. A launch-time listen override is reported
only on edits since the last successful reload. A remote listener retains
its active password source when a saved edit removes remote access. Failed
validation leaves the live settings and comparison baseline intact.

Password changes invalidate the lease of each password-authenticated
socket, including browser upgrades waiting for hello. A negotiated
`paseo.bearer.` subprotocol still requires a matching password hello.
A rejected bearer offer cannot be retried with another password on the
same connection. Open a fresh socket to supply a different credential.
Use hello alone when a password is not a valid subprotocol token.
The local owner's detailed reload reply includes `passwordConfigured`
and, on a change, `disconnectedSessionCount`. This counts authenticated
physical sockets signalled for closure. Cloned leases held by in-flight
jobs or download tickets are invalidated without inflating the count.
The generic config editor redacts `passwordVerifier` and refuses to set
or delete it.

On Unix, a loopback owner can negotiate `daemonPasswordManagement`.
Send `daemon.auth.password.set.request` with a request ID and a string
`password`, or an explicit null to remove it. A local credential or
one-use desktop ticket already proves ownership. If the caller supplies
`currentPassword` for an existing verifier, it must match. With
`pilsnerPasswordRules`, new passwords are 12 to 256 UTF-8 bytes without
control characters or leading/trailing whitespace. The success response
reports the request ID, `passwordConfigured` and the disconnection count.
Subscribers to `status.server_info` receive their own updated status.
With a launch-only credential, server info and daemon status report
`passwordManagedByEnv: true` and password management is disabled. Reload
lists changes to shadowed password sources under `overrideControlledPaths`
without disconnecting password sessions. The RPC refuses externally managed
files or launch credentials (`managed_by_env`), stale
credentials on disk (`config_conflict`), invalid inputs and callers
without a local owner grant. Reload and inspect status after an uncertain
save; do not retry a rotation in the background.

On Linux, `tunnelProviders` and `workspaceScriptTunnels` require configured
first-party loopback profiles. The pinned provider list lacks a workspace
argument. It returns a sorted union of profile IDs for authorized, trusted
workspaces with a verified service bound to the configured port. It never
returns executable paths, commands or workspace IDs. The separate open
and close requests must select that exact workspace and service. Opening
rechecks the terminal and listener after startup. Receipts are bounded to
the latest 512 script operations in this daemon process; replay of an old
close cannot stop another exposure while its receipt is retained. Manual
tunnels and service-owned tunnels have separate ownership. Reconnect after
adding a profile to negotiate the new capabilities.

A loopback owner can use `workspace.editor.action.request` when the host
advertises `pilsnerEditorHover` or `pilsnerEditorNativeDebug`. Select a
trusted workspace by `workspaceId` and a relative `path`. The base actions are
`{kind:"hover",line,column}` (zero-based UTF-16 position in saved
C/C++ source) or `{kind:"debugNative",revision}` (the exact `sha256:`
file revision observed by the client). No credentials, commands or
adapter arguments are accepted. The host snapshots just that regular
file and checks its authority again before returning the result. A
managed host requires both file read and tool authority.

Match `workspace.editor.action.response` on the request ID, workspace,
path and full action. A `hover` result has nullable symbol text.
A `debugged` result carries the entry and stepped instruction addresses,
the exit outcome and bounded output. Other result statuses are
`unavailable`, `denied`, `invalidFile`, `busy`, `timedOut` and `failed`.
An unavailable connection cannot queue or replay an editor action.

With `pilsnerEditorNativeSourceStep`, use `{kind:"debugNativeLine",revision}`
to advance to the next mapped Rust line. With
`pilsnerEditorNativeSourceBreakpoint`, use
`{kind:"debugNativeBreakpoint",revision,source:{path:"src/main.rs",line:15}}`.
The path is relative to the trusted workspace; lines start at one. The host
checks source access before and after execution. A mapped line identifies a
location in the executable's build, not a digest of the current source.

The preview starts a new run and follows at most 128 instructions from
entry. A `breakpointHit` must name the requested path and line at the stop.
`breakpointLimit` and `breakpointInterrupted` report the last stop;
`breakpointExited` and `breakpointUnmapped` have no second source location
or register comparison. The worker records the stop and resumes automatically.
This does not leave an interactive process attached.

The legacy `list_available_editors_request` and `open_in_editor_request`
support an explicitly configured Linux editor. Set `PILSNER_VSCODE_EXECUTABLE`
to an absolute path to an executable that is not group- or world-writable.
Only a loopback owner can select the `vscode` ID with mode `open`. Use an
exact canonical, trusted checkout and a regular file inside it. The editor
receives a validated path, not a pinned descriptor. Reveal mode and
automatic discovery are unavailable.

`daemon.get_status.request` returns the authenticated server's identity,
actual bound address, process start time and optional provider summary.
The native process has no Node executable, so its required `nodePath` is
empty. With `includeProviders:false` only basic status authority is needed.
The default summary reads the catalog without running provider commands.
An explicit `forceRefresh` also requires refresh authority and probes only
enabled profiles that opted in. Refusal is correlated and keeps the
connection usable for authorized requests.

With `pilsnerAgentDelete`, a local owner on a loopback daemon can use
`agent.delete` with one `id` (exact or a unique literal ID prefix) and a
required operation key. The result has `deletedCount: 1` and `agentIds`
containing the canonical ID. The graphical `delete_agent_request` accepts
only the full `agentId`, uses the request ID when no operation key is
provided and returns `agent_deleted` or a correlated `rpc_error`.
Permission checks bind the resolved agent and workspace at selection,
commit and replay. A committed removal clears matching timeline and
queue subscriptions and emits an agent directory removal to subscribers
who had the item. Reconnecting clients can reconcile from the same sequence.

With `workspaceSetupRun`, send `workspace.setup.run.request` with a request
ID and workspace ID. The response's `started` field records acceptance,
not completion. A non-null error indicates refusal. A duplicate can
return false with no error. Negotiate `owned_subscriptions` and
`workspace_setup_observation` for `workspace.setup.subscribe.request`.
The initial snapshot and later `workspace_setup_progress` messages are
scoped to that physical socket and workspace. Release the subscription
when leaving. See [workspace configuration](workspace-config.md) for
trust and interruption rules.

Clients advertising owned_subscriptions get socket-local timeline and
directory handles. The session event stream selects named updates. Release
each with subscription.release.request; another socket with the same clientId
has independent membership. Legacy clients replace their combined timeline.

For `session.events.set_subscription.request`, send an array of event names
and an optional boolean `notifications`. As in both pinned WebSocket decoders,
unknown array entries are ignored. A malformed container or notification
flag yields `rpc_error` with `unknown_schema` for a correlated request,
without replacing listeners. Repetitions never hide a later valid category.
The 64-owner limit counts subscriptions, not names in a request. Each
acknowledgment carries an ID. Legacy sockets replace one event set and get
untagged live events; owned sockets get the matching ID on each copy.
An empty event set clears legacy interest but cannot cancel a peer's view.

For legacy clients only, `project_updates` without
`explicit_event_subscriptions` opts the connection into project changes.
Adding a matching explicit listener still produces one copy. All other
connections need an explicit event request. Project visibility is checked
at delivery for additions and removals.

Graphical queue item IDs use the original client ID when supplied, so the
composer can resolve optimistic rows. CLI queue operations use the private
dispatch ID. Both refer to the same row.

The active agent and workspace directories accept a page of 1 to 200 rows.
Use the returned nextCursor with unchanged filters and ordering. Cursors
encode the sort boundary, so removing the last result does not skip the
following page. Paging does not freeze concurrent edits. Subscribe on the
first page; the socket remembers the IDs returned in matching continuation
pages. Filtered live updates insert matching rows and remove rows previously
visible to that subscription. The host tracks up to 65,536 IDs per view.
Workspace and agent IDs, not directory paths, distinguish shared checkouts.

An inclusive agent list (`includeBackground: true`) includes foreground
agents in background workspaces. Individually backgrounded agents require
the socket to have advertised `background_agents: true`, even when they
also belong to a background workspace. This affects discovery, not
authorized exact-ID reads. The two inclusive views have separate paging
cursors, sync generations and live membership. Without the inclusive flag
both exclude background workspaces and background agents.

An outstanding permission moves an agent into requiresAttention and an
active workspace into needs_input. Internal helpers remain hidden.
Clients advertising `workspace_waiting_status` see a waiting workspace as
`waiting`. Older clients receive `running` in lists, exact reads and live
upserts. This translation happens after assigning directory revisions and
uses the inner hello for a routed connection. Other statuses are unchanged.
Workspace status uses stored activity and live permissions, without probing
providers. Without a sync argument, reconnect by fetching fresh pages.

When the host advertises `directorySync`, pass `sync: {}` on the first
project, workspace or active-agent directory read. Do not use filters on
sequenced reads; agents require `scope: "active"`. Save each collection's
generation and headSeq independently. On reconnect send
`sync: {generation, afterSeq}` and reestablish subscriptions. Apply the
returned upserts and removals in sequence order. A generation mismatch,
restart, expired removal history or cursor beyond the current head returns
a replacement snapshot. Background-inclusive and foreground views have
different generations. A changes response with no rows still establishes
membership for every previously visible row on a resubscribed socket.

Sequenced reads are complete, unpaged projections from a read-only WAL
snapshot. Each view allows 65,536 rows, 16 MiB of selected SQLite data and
48 MiB of projected JSON before envelope overhead. The host rejects larger
reads explicitly; use ordinary pagination in that case. The in-memory
index retains fingerprints and the last 5,000 removed IDs, not transcripts.

`project.rename.request` takes a projectId and customName. Null or whitespace
resets the override. The resulting project descriptor carries both the
resolved projectDisplayName and the nullable projectCustomName. Observe
`project.update` on the session event stream to follow changes.

With `workspaceLabels`, request `workspace.label.list.request` and optionally
send `subscribe: {}`. Save the response generation and headSeq. On reconnect
send `sync: {generation, afterSeq}`; apply removals and upserts for changes,
or replace the entire catalog on a snapshot. A restart, stale journal or
ahead cursor forces a snapshot. The catalog lives on the host; the returned
subscription belongs to one socket. Assignment changes appear on workspace
rows. Catalog changes arrive on `workspace.label.update`.

Use `workspace.title.set.request` with null to restore the derived name.
`workspace.pin.set.request` takes a boolean and returns a timestamp or null.
Agent creation accepts top-level string labels and JSON metadata. Use
`update_agent_request` to trim and set the name or merge label keys.
The parent label is reserved for lifecycle operations. Agent and workspace
`.metadata.update.request` patches replace entire top-level values; null
removes a key. The encoded metadata and agent label maps each allow 64 KiB.

Hosts with `providerInstallation` support inspection through the selected
profile's executable search path, independent of enablement. Inspection
reads executable metadata each time and never starts the provider.
The current adapters report no host-managed update support: `canUpdate`
is false, update checks return null and attempts to update return an
explicit error. An owned update subscription returns a null snapshot and
counts against the socket's subscription budget until released. Provider
versions and vendor update streams remain unqualified.

Script list and lifecycle messages are workspace-scoped. Only the host's
trustedWorkspaces setting can authorize a configured command. Stopping a
script preserves replay and exit status in the terminal worker. See
workspace-config.md and terminal-scripts.md.

On hosts with `pilsnerScriptTunnelPicker`, send both `workspaceId` and
`scriptName` on `tunnel.providers.list.request` to select an exact running
service. Omit both for the legacy list of eligible services. The picker
does not accept a host or port. An empty list means no approved profile
matches the live listener and the caller's current permissions.

With `tunnelExposures`, a Linux loopback owner can open a configured
profile using `tunnel.exposure.open.request`. The numeric loopback IP and
port must match the profile exactly. The profile must name a single
registered, trusted, active workspace. The host assigns a fresh exposure ID;
the connecting response precedes launch. Labels and slugs are display data.
Close with that host-assigned ID. A stale ID cannot stop a replacement.

`tunnel.exposures.list.request` lists active general exposures only. Its
`observe:true` replaces this socket's previous observation. Apply
`tunnel.exposure.changed` for that subscription ID until release, socket
loss or configuration reload. After reconnect or reload, list and observe
again. Releasing the subscription does not close a tunnel. Script and CLI
sessions compete for the same profile but keep separate lifecycle controls.

On hosts with `creationLifecycle`, send an `idempotencyKey` on
`workspace.create.request` or `agent.create.request`. A caller can select
a workspace ID (`wks_` followed by 16 lowercase hex digits) or an agent ID
(canonical lowercase UUID). Omit the ID for host allocation. Reuse the
original body and key on retry; only `requestId` and `subscribe` may change.
The completion reply includes `creation`, the committed receipt, and the
usual top-level resource fields. The latter can reflect later agent edits.

Use `subscribe:true` on creation for progress, or send
`creation.subscribe.request` with `kind` (`workspace` or `agent`) and
`idempotencyKey` to recover a snapshot and subscribe on a new socket.
Use `subscribe:false` on the latter for one read. A missing key returns
a null snapshot. Release an observation with `subscription.release.request`.
Apply only newer revisions of `workspace.create.update` or
`agent.create.update` for the matching kind and key.

An accepted creation belongs to the host even after disconnection. The host
allows four pending creates per socket and sixteen across sockets. Progress
can include `workspace_ready`, `agent_ready` and `prompt_started`, followed
by `completed` or `failed`. Only the matching initial runtime turn can
confirm prompt startup. A failed launch can leave a saved agent; inspect
`failedStage` and the returned IDs. If `outcomeUnknown` is true, reconcile
the resources and queue before starting any new operation.

When `pilsnerPairingInvitations` is advertised, the local owner may request
`daemon.get_pairing_offer.request` with a fresh request ID and no options.
The response uses the legacy `url` field for an opaque `pilsner-invite-v1.`
invitation, not a browser address. The QR field is null; clients render the
invitation locally on demand. A disabled relay
returns `relayEnabled:false` and no invitation. Check `error` before
interpreting the relay state. Use `pilsner host add -` to redeem via stdin.

Native actions use message type pilsner.request, action, args, requestId and
idempotencyKey. An accepted reply uses pilsner.response and payload.result.
Use the same key with the same inputs after an ambiguous creation result. The
Rust SDK correlates responses, and the CLI exposes --key. SSH carries these
actions, finish waits, bounded directory and history pages, usage reports
and schedule requests. Schedule create and run-once use requestId for
replay, including across a new SSH process. See crates/client/SSH.md.

Hosts advertising `pilsnerProjectedLogActivity` accept `logActivity:true`
on timeline requests. These replies omit the live agent snapshot, include
permission metadata and tool lifecycle summaries, and omit tool arguments,
results, private answers and approval notes. History uses projected tail
and before pages. Follow uses canonical after pages, validates the complete
page before printing and only resumes against the same server ID and epoch.
Older agents may lack permission history. Legacy raw reads keep their
previous event format; they are not a redacted log export.

The local owner's `daemon.diagnostics` action returns a structured snapshot.
The compatible `diagnostics.request` returns the same JSON as a string in
`diagnostics.response.payload.diagnostic`. A password, paired device or
organization session cannot request this owner report. Unlike the upstream
report, it excludes environment values and log lines. The process section
includes the PID and, when available on Linux, RSS, peak RSS and thread count.
Runtime counts include the requesting direct connection. SQLite counters
share a read-only transaction; worker and process samples are independent.
An absent worker is distinct from an unavailable one (two-second deadline).
Older workers may omit script counts. These are observations, not a durable
record or proof that an external operation completed.

The compatibility codec is apps/workspace/packages/protocol/src/messages.ts.
Legacy create_agent_request receives status agent_created or agent_create_failed;
agent.create.request receives agent.create.response. Preserve clientMessageId
separately from internal queue IDs. Reconciliation uses timeline epochs and
sequence windows. A stale epoch requests a reset. On reconnect, reestablish
agent.timeline.set_subscription.request and page from the last confirmed cursor.
Browser canonical history can be projected by the Rust worker. Requests to
refresh provider snapshots acknowledge first and later return the catalog.

Projected text retains the union of its source ranges and the last chunk's
timestamp. Clients negotiating `reasoning_merge_enum` can receive the
`reasoning_merge` marker. Older clients see the same merged text without
that marker. Canonical reads preserve the separate source rows.

For an idle agent, send `agent.config.apply.request` with `agentId`, optional
`expectedProvider` and a `config` containing `modelId`, `modeId`,
`thinkingOptionId` and/or `options`. A missing field is unchanged. Null
clears model, thinking, or a top-level key inside options. The individual
`set_agent_*_request` forms use the same host checks.
An accepted edit persists all choices together and retires the idle launch
template. The next native session still has to accept dynamic choices. A
running turn, pending queue, unresolved rewind, unsupported option patch
or changed provider prevents the edit.

With `providerOptionControls`, query `provider.controls.list.request` with a
`draftConfig` before offering a setting. Older clients can query
`list_provider_features_request` and send `set_agent_feature_request`.
The host resolves saved command queries against the agent's own workspace.
See provider-commands.md for adapter support.

For a turn boundary, `messageId` is `prompt:SEQUENCE`, distinct from the
composer-supplied `clientMessageId`. Send `agent.rewind.request` with
`agentId`, `messageId`, `mode: "conversation"` and a stable `requestId`.
Clients negotiating `timeline_rewind_operations` receive a same-epoch
`agent.timeline.rewind` marker with `seq` and `retireFromSeq`. History pages
include the retirement markers in their window. A client without this
capability receives `agent.timeline.replacement` and must reload history.
Its visible epoch gains `.r1` on the first confirmed rewind, `.r2` on the
second and so on. The stored epoch and sequence numbering stay intact.
Failed, unconfirmed and replayed requests do not advance the suffix.
Only cursors for the current view and retirement count can resume a
page, certify a subscription or select a fork boundary. Search, prompt
indexes and streamed timeline entries use the same view as history.
Native recovery actions are `agent.rewind.status` and
`agent.rewind.keep-original`; the latter requires the unresolved request ID.

`archive_agent_request` returns `agent_archived` with a stable archive time.
Use `fetch_agent_history_request` with `filter.workspaceId`, `archivedOnly`
and `excludeSubagents` for the workspace archive. Pass `pageInfo.nextCursor`
as `page.cursor` with the original filters and sort. Pages contain at most
200 entries. Archive and the original `agent.restore` operate in active
workspaces.

`refresh_agent_request` takes an exact `agentId` and `requestId`. The
correlated `status` reply includes `agent_refreshed`, the agent ID and
`timelineSize` (visible rows, with adjacent deltas merged). Errors return
`rpc_error` with `agent_refresh_failed`. With `pilsnerAgentReload`, the
`agent.reload` RPC accepts `{"args":{"id":"ID, prefix or title"}}` and
optional launch `agent` and `workspace` bindings. It returns `agentId`,
`status: "reloaded"` and `timelineSize`. The caller must have read and
resume permission plus any required stop and restore permissions.

Concurrent requests share a reload. The host holds queued prompts, drains
the old runtime, and reopens the conversation without restoring its
workspace. No prompt is submitted. The next explicit prompt starts the
runtime using the saved session. The host admits up to eight simultaneous
agent reloads and four pending replies per connection. Heartbeats and
other requests continue during provider reads.

For a saved, idle Codex session with an empty queue and a verifiable local
history, the host can read up to 256 completed text exchanges under one
15-second deadline. Both legacy and paginated responses must preserve
the original thread, turn IDs, prompts and response text. A completed
turn may also contain up to six public reasoning summaries before the
final reply. Item order, each native ID and up to 16 ordered text parts
(64 KiB combined per summary) must agree exactly with local history.
Raw reasoning, commentary and tool items are outside
the supported shape. Only an exact extension can append. A mismatched
prefix or stale comparison returns
`historyDiverged: true` on the graphical reply. An unreadable, incomplete
or unsupported history leaves local rows intact. This does not import
tool-rich transcripts, create missing sessions or recover other providers'
external activity.

With `provider: "opencode"`, a local owner can list and attach native
OpenCode sessions at one registered checkout. Discovery filters the most
recent 200 sessions by the exact directory. Import rechecks that directory
against the exported session, requires complete paired text messages and
valid parent handles, and rejects an outstanding revert. Each command is
bounded to 10 seconds and 2 MiB. Receipt keys are scoped by provider.
This path does not support host-wide discovery or new-workspace placement.

The local owner can use `agent.import` with `provider: "codex"`, `sessionId`,
an absolute `cwd`, and optional `labels` or a matching `workspaceId`. The
graphical `import_agent_request` also accepts `providerId` and
`providerHandleId`. By default an active workspace must match the checkout
exactly. Multiple matches require a specific workspace on first attachment.
For a new workspace, set `newWorkspace: true` instead of `workspaceId`.
This requires workspace creation permission and the exact root of an
active, registered project. It adds a local workspace record without
changing the checkout or starting setup. A retry returns the same agent
and workspace, even if the directory now has multiple workspaces.
Import does not fall back to an alternate provider or send a prompt.
Up to four imports can read provider history at once. The historical
thread must have the same working directory at both metadata checks and
on any full-thread response. Only the completed exchanges described above
can be attached. A committed receipt is usable without the provider.
The graphical reply is a correlated `status` carrying `agent_resumed`,
the agent snapshot and visible timeline size, or `agent_create_failed`.

The picker uses `fetch_recent_provider_sessions_request` or the owner's
`agent.sessions` RPC. These accept an optional absolute `cwd`, `providers`,
an RFC 3339 `since`, a case-insensitive title or ID `query`, and `limit`
(1–200, default 20). Run `pilsner agent sessions` in a checkout or use
`--all` to omit the directory. Within the last 256 unambiguous active
workspace registrations, a host-wide request filters by access before
starting one provider and again before publishing. A scoped RPC can specify
`workspaceId` with its directory to resolve a shared checkout. With the
`importSessionWorkspaceScope` feature, the graphical picker sends that
same pair and keys each cached result by workspace as well as directory.
Show all omits both fields. Older hosts receive directory-only requests.
The host
never returns prompt previews or undated rows. One read scans up to eight
64-row pages and 8 MiB of provider responses. Search covers at most 200
matching-directory candidates. Older results may be absent. The response
omits attached threads and includes the filtered count for matching rows.
Only local-owner sockets on loopback hosts advertise workspace targeting
and search. The listing does not guarantee a thread has a supported history.

When `archiveHeads` is advertised, use `workspace.archive.sync.request`
with empty args or `agent.archive.sync.request` with `args.workspaceId`.
The first page covers 100 normal and 100 background workspaces separately,
or 100 non-delegated archived agents in one workspace. Workspace summaries
retain the most recent chat and up to 49 more titled chats. If `complete`
is false, search the full archive via `workspace.archive.list.request`.
Use a limit of 1 to 200 and page with the last row's `archivedAt` and
`workspaceId` in `before`. This boundary remains valid after a restore.

Each socket owns up to 32 archive subscriptions. An exact cursor receives
empty changes. A stale cursor or new daemon epoch gets a fresh snapshot.
Use `subscription.release.request` on the owning socket. Directory subscribers
receive removals on archive and upserts for active conversations on restore.
The archive command preserves checkout files. Inspection, restore and undo
support existing directories. A missing directory must be recovered separately.
There is no forced worktree deletion or automatic rebuild of a missing checkout.

With `features.agentDetach`, send `agent.detach.request` with an exact
`agentId` and `requestId`. The response echoes both with `accepted` and
nullable `error`. A local MCP create may supply an authorized launch agent;
the host binds it to the child inside the parent's workspace. Parent IDs and
reserved parent labels are not writable through ordinary creation requests.
Snapshots derive the same-host label `paseo.parent-agent-id` from that link.
Detaching removes the link and its tab hints without stopping a process or
changing a queue. Repeating detach is safe. Closing an attached CLI viewer
does not change any persisted relationship.

The daemon negotiates compact catalog bodies and hash references separately
per socket. See provider-snapshots.md for cache validation and push shapes.

When server_info.features.agentMessageQueue is true, send agent.queue.sync.request
with args.agentId, optionally subscribe and the last sync cursor. Each socket
owns up to 32 queue subscriptions. An exact cursor returns empty changes;
a missing, stale or foreign cursor gets a bounded snapshot. Live deltas use
the persistent agent revision as their watermark, independent of the positive
display position. Release by subscription ID on the owning socket. A queued
message can be withdrawn or promoted; active deliveries cannot be withdrawn.
The native CLI accepts --active-turn-behavior queue, steer or interrupt on
send. A rejected steer stays queued; an uncertain one requires review.

With `features.pilsnerScopedAgentRun`, send `agent.run` with an operation key
and `{agent?, workspace?, args}`. The nested args use the agent creation
fields, with a prompt or image. An unbound run needs a host directory or
workspace ID. A bound run must use the inherited workspace and cannot
replace its path. Only a local launch can claim an agent parent. The host
derives parentage and checks the effective model, mode, placement and
workspace creation policy before durable creation. The result is
`{agent, cwd}`; repeat the same request and key to recover the receipt.
An unbound CLI can fall back to `agent.create` on an older host. A bound
CLI requires a scoped host and verifies the launch server identity.

`features.pilsnerRunWorkspace` adds `args.newWorkspace` to `agent.run`.
Set `args.cwd` to the source path and supply an isolation of `local` or
`worktree`. The worktree recipe shares the workspace-create mode, slug,
branch, base, forge and change number fields. It cannot override an
inherited launch scope. Authorization covers the source and the resolved
destination. A separate receipt binds the run input to a single workspace
operation before checkout. After successful creation, a replay resolves
the agent's workspace without running the Git preparation again.

With `features.pilsnerRunEnvironment`, an unbound local `agent.run`
may include `args.env`, a map of at most 100 portable environment names
to strings (16 KiB per value, 64 KiB total encoded). Empty strings and
embedded equals signs are supported. Invalid names, case collisions,
reserved names, nested launches and remote requests are refused. The
creation receipt binds the contents and policy sees only the key names.
The environment is not part of the returned agent record or event stream.

With `features.pilsnerTurnOutputSchema`, `agent.run` and a queued
`agent.send.scoped` accept an optional `outputSchema` object. The host
keeps it on that turn only. It appends the JSON requirement for the
provider at dispatch and sets native `turn/start.outputSchema` for Codex.
The CLI uses a bounded Draft 7 validator with URL and file resolution
disabled. Corrections use stable per-agent keys; the CLI never retries
a timeout, permission request, failure, missing answer or unknown send.

Use `pilsnerRunOutput: true` on a finish wait to recover that turn after
a follow-up. It cannot be combined with `pilsnerRecord` or a message
wait. It requires both the agent read grant and finish permission. The
host sets `final.pilsnerEarlierTurn` if it reconstructed a prior result
and returns only its ID and marker in the final snapshot. An earlier
response cannot trigger a new correction in the current conversation.

With `features.pilsnerScopedAgentSend`, `agent.send.scoped` takes the launch
envelope `{agent?, workspace?, args}`. The host resolves an ID or unique
prefix in that workspace and checks `agent.send` on the canonical resource.
The sender must match the launch agent. Automation keys also require
`schedule/run-once`. Reuse the original operation key, behavior and input
after a lost reply. A send with `legacyReceipt: true` uses the previous
receipt digest and output shape; do not change modes on retry.

With `features.pilsnerSendOutcomes`, a non-legacy receipt's `messageId` can
be passed as `pilsnerMessageId` on `wait_for_finish_request` together with
the canonical `agentId`. The reply returns only `final.id` and no transcript
or permission contents. The host checks this message's outcome when the
queue settles. Held, withdrawn, failed, cancelled and interrupted messages
return an error even if a different turn succeeded. Unknown outcomes require
review. A caller cannot combine this mode with `pilsnerRecord`. Ordinary
finish waits and clients without the extension keep the existing snapshot.

Creation and follow-up requests accept inline images and structured context.
Text, chat history, reviews, forge issues and change requests are normalized
before admission. The provider receives history, then the prompt, then other
context. Rich steers wait for a new turn. An empty prompt is valid with a
nonempty attachment or image. The pinned queue can carry attachment objects
but has no field for inline image bytes.

Limits: 32 context objects, 512 KiB of context, and eight PNG, JPEG, GIF or
WebP images (5 MiB each and 10 MiB total after decoding). The Rust host
checks the MIME type, full decode, dimensions and animation work. Codex gets
private temporary files; Claude, Pi, Oh My Pi and image-capable ACP peers
receive native blocks. OpenCode image turns are unavailable. Invalid sends
return send_agent_message_response with accepted=false and a bounded reason.

Unix hosts advertise uploadedImageAttachments. Send file.upload.request, then
FileBegin, FileChunk and FileEnd on the same authenticated socket and request
ID. Each socket accepts four concurrent uploads totalling 16 MiB; host
reservations stop at 64 MiB. Chunks are at most 256 KiB. An idle transfer
expires after ten minutes. The session ping/pong pair echoes the request ID
and optional client time so unpaced clients can wait between chunk windows.

The host currently accepts only the supported image types and size limits
above. Use the full file.upload.response receipt with role=image for an
agent request. The queue exposes the descriptor, while native delivery uses
a private snapshot taken on admission. An uploaded timeline image can be
read with file_explorer_request, mode=file and the exact receipt path.
For binary_chunking_v1 with acceptBinary=true, FileEnd completes the read;
there is no second JSON success response. Other platforms retain inline
image transport.

Use wait_for_finish_request with an agent ID, unique ID prefix or exact title.
Each socket can have 16 concurrent waits, with independent optional timeoutMs
values. A waiter observes queued successors and returns an idle, error,
permission or timeout snapshot. Disconnect drops the wait without stopping
the turn. The host searches at most 4,096 visible events for the last reply,
returning up to 256 KiB of its UTF-8 suffix and up to 8 KiB of error detail.

Agent-sourced sends require a local owner connection and the exact ID of a
visible, active source agent. An explicit sourceAgentServerId must match
this host. The sender is an attribution, not a grant of access. The queue
stores the title as it was at admission. The creation receipt binds the source
ID independently of the title. A client negotiating agent_active_turn_behaviors
can steer an active provider; source messages default to steer on that
connection. Older clients queue source messages unless they explicitly
interrupt. The raw event preserves user text separately from the sender;
the pinned timeline and provider receive the escaped attribution marker.

When `features.providerSwitching` is true, send `agent.provider.switch.request`
with `agentId`, `provider`, `text` and a stable `messageId`. The optional
`activeTurnBehavior: "queue"` allows deferred delivery; direct changes require
an idle or failed agent. Model, mode, thinking, provider options, images and
context belong to that message. A queued response includes the client ID and
`deliveryStatus: "queued"`. Dispatch rechecks permission for the resolved
destination and holds the queue on refusal. The target gets at most 80 projected
history items within 100,000 UTF-16 units from a suffix of at most 512 rows and
512 KiB. An explicit chat-history attachment replaces this generated context.
Raw tool payloads, reasoning and images are excluded from the history summary.

Only sockets advertising `timeline_provider_switches` receive `provider_switch`
markers. All clients receive original provider labels and the active segment's
starting sequence, including on pages from older segments.

With `timelineFreshnessCheck`, a timeline subscription may include a `cursors`
map indexed by agent ID. Up to 1,024 IDs are sorted and deduplicated. The host
answers only for selected IDs that have cursors. A loaded agent at exactly the
requested epoch and sequence returns `current` with a snapshot. All other
answers are `behind`, requiring catch-up. Without cursors the response omits
both maps. A subscription belongs to the requesting socket.

A history fetch with a cursor defaults to `after`. This always advances
incrementally except on reset. A stale epoch sets `staleCursor`; a position
ahead of a restored database or before the available range sets `gap`.
Either returns a fresh tail with `reset: true`. The daemon advertises
`features.wholeTurnTimeline` so SDKs can send `wholeTurns: true`. With this option,
tail and before pages extend to the selected turn boundaries, including
steers and any provider transition attached to the prompt. The host bounds
whole-turn reads to 4,096 active rows and 8 MiB of stored event JSON. An
oversize page returns an explicit error. `mergeWindow: true` is echoed
for out-of-range prompt jumps, including rejected requests.

`agent.fork_context.request` returns a text attachment tagged `chat_history`.
Omit the boundary for the current transcript, or specify a projected row's
`boundaryCursor` or `boundaryMessageId`. The cursor takes precedence.
Retired, unknown and partial projected-row boundaries return an error with
no attachment. The read uses an independent SQLite snapshot; it never starts a
provider or creates an agent. Each host allows two concurrent readers. Reads
above 4,096 active source rows or 8 MiB of selected text fail explicitly.
The result is limited to 100,000 UTF-16 units. The attachment is submitted
only when the user sends the new draft.

The native CLI registers a socket-local `watch` before loading 250-row log
pages. It emits contiguous live rows, fills gaps from storage and resumes from
the last printed sequence after up to three reconnect attempts to the same
server. `queue_changed` wakes status reconciliation without adding a row.
Quiet connections reconcile after 30 seconds. JSON run uses the finish wait.

A live permission uses agent_permission_request and a matching
agent_permission_response. Requests are scoped to a running provider and an
agent. Supported decisions are allow once, deny and cancel. A resolved ID cannot
be replayed. Updated provider policy or substituted tool inputs are unsupported.
The response does not prove that a tool executed.

When a private loopback owner negotiates `toolPolicyEvaluation`, agent
creation accepts `config.toolPolicy`. Example:

    {"preapproved":[{"kind":"tool","name":"CodexFileChange"}],"unmatched":"ask"}

Each approved request receives a one-time decision. Native tool names match
exactly. An MCP rule uses `{"kind":"mcp","server":"example","tool":"read"}`
and requires a trusted server and tool identity. A displayed name never
authorizes a request. The current Codex adapter identifies `CodexBash` and
`CodexFileChange`. Command approval requires an identified current turn,
item and concrete command. Network or expanded permissions do not qualify.
File approval requires a single matching in-progress patch from the same
thread and turn. A reason or grant root cannot supply that evidence.
Generic ACP titles, questions and unidentified calls use
`unmatched`: ask a person by default, or decline with `"deny"`. An optional
`denyMessage` cannot change a provider's decision-only wire format. These
rules govern callbacks only; they cannot intercept actions that the provider
performs on its own. Schedules do not accept the option.

With `pilsnerPermissionOptions`, the local permission listing can opt in
to per-request `acceptsInput` and `acceptsMessage` flags. For Codex, Claude and Muse public
questions only, an explicit allow uses `updatedInput.answers` keyed by
question header. The adapter resolves the native IDs in memory. Other
approvals cannot change tool inputs. Denial notes are for the authorized
live resolution event; they do not change the native decline/cancel choice.
`pilsnerPermissionQuestionInspect` enables `permission.question.inspect`
for one pending agent and request in the caller's launch scope. Only public
question text, headers, choice labels and selection mode are projected.
Protected or mixed requests allow denial but not inspection or approval.
Muse sends a decision only for a matching live session and turn. The
adapter waits for both a matching native command acknowledgement and a
settlement with the corresponding outcome and answers. A conflicting
confirmation is an error, not a successful response. Public summary
parts may append; a snapshot cannot rewrite already published text.
Muse foreground tool activity uses a public ID unrelated to the provider's
call and item IDs. A matching turn terminal settles unfinished foreground
rows as canceled or failed; it cannot establish a detached tool's outcome.

An owner connection advertising `pilsnerGraphicalQuestions` may send
`permission.question.inspect.request` with separate `requestId`, `agentId`
and `permissionId`. It receives a direct `permission.question.inspect.response`
echoing all three, containing either `questions` or a fixed error. Each
socket admits four outstanding lookups; requests are limited to 4 KiB.
Only live public requests carry `metadata.pilsnerQuestion: true`. This
marker appears in both pending snapshots and permission events. Inspecting
never resolves a permission. A subsequent `agent_permission_response` uses
the permission ID, not the lookup correlation ID.

With a listener, Claude uses `--permission-prompt-tool=stdio` and a
correlated initialization exchange before the first user frame. A
`can_use_tool` request receives one decision for the matching tool-use ID.
The native input remains on the host. An answer to `AskUserQuestion`
uses normalized headers in Pilsner and full question text in the native
response. An explicit denial can include a message. Withdrawals retire
the corresponding request. A display name alone never grants access.
Without a listener the one-shot launch closes stdin after the prompt.

`pilsnerManagedWorktrees` enables local-session `managed.worktree.create`,
`managed.worktree.list` and `managed.worktree.archive`. These use the same
launch context, resolved policy checks, journal and archive receipts as
workspace tools. Lists intersect live Git checkouts with managed, active
workspace IDs. Archive accepts an unambiguous directory name, branch or
absolute path within the selected repository and retains working files.

The `pilsnerPermissionInterrupt` feature negotiates a denial with
`interrupt: true`. In addition to the permission decision, the host
authorizes `agent.stop` on the resolved workspace and agent. The live
provider must accept the exact request ID before the host holds queued
prompts and stops that turn. Dispatch stays locked until both steps
finish. If the provider exits on its cancellation reply, the hold still
applies. A stale request cannot interrupt a later turn. For a bulk
denial the CLI requests interruption on the last decision only.

See the terminal-bridge, workspace-bridge, indexer and host-links crate READMEs
for binary, directory and relay contracts. The Hub HTTP API is documented in
crates/hub/README.md. The compatibility ledger records individual frame tests;
passing one codec case does not qualify every client or the entire workflow.

## Provider child conversations

Use `agent.provider_subagents.list.request` with `parentAgentId`.
For `agent.provider_subagents.timeline.get.request`, send both the
parent ID and the returned `subagentId`, and advertise
`projected_subagent_timeline`. A history page defaults to 32 rows
and returns at most 64. Send a cursor for forward catch-up or specify
`before` with the oldest cursor to page back. A stale epoch or an
expired forward cursor returns a reset and a fresh tail.

Both SDK versions can observe `agent.provider_subagents.update` via a
session event subscription. Negotiate `provider_subagents` to receive
descriptors and `projected_subagent_timeline` for timeline items.
No subscription is implied by fetching a list. Every reader needs current
access to the parent and its workspace and history. A child ID alone
cannot select another parent's history. Parent controls never target
the child. Only explicitly linked Codex children produce observations;
the daemon never starts a provider to answer a history request.

## Legacy worktree and session requests

For a registered Git project, `create_paseo_worktree_request` takes
`cwd`, optional `projectId`, `worktreeSlug`, `refName` and a local
`branch-off` or `checkout` action. Naming hints do not invoke agents.
This route runs no setup scripts. Change requests may use either
`checkoutSource` or `githubPrNumber` with a trusted source and repository,
configured Git and explicit network authority. This legacy route accepts
only a single approved HTTPS origin. It pins the advertised commit and
rejects replacements of the selected origin before fetch.
`paseo_worktree_list_request` returns
the registered live worktrees for a matching `cwd` or `repoRoot`.
`paseo_worktree_archive_request` archives one managed workspace and
retains the Git directory and files. It rejects forced or destructive
options. Retry a lost write response with the original request ID.

`resume_agent_request` accepts a saved provider and session ID in
`handle`. It requires a unique current binding, access to the agent and
history, and a restore grant for an archived agent. Overrides must match
the saved setup. It returns `status: agent_resumed` without starting a
provider or dispatching prompts. `cancel_agent_request` targets the
observed active turn and holds queued work. Idle cancellation is a no-op.
A request ID selects a typed cancellation reply. Legacy success is silent.

## Checkout history

Hosts advertising `checkoutRefresh` accept `checkout.refresh.request`
for a registered checkout. A local status read notifies subscribers and
schedules a new diff observation. `checkout.rename_branch.request` takes
`cwd`, `branch` and a stable `requestId`; its reply includes `currentBranch`.
The `workspaceBaseBranch` capability enables `workspace.base_branch.set.request`
with `workspaceId`, `baseRef` and `requestId`. Successful replies contain
`accepted: true` and the resolved reference. Checkout status exposes the
saved selection as `baseRefExact`. See [Git operations](git-bridge.md).

`commitsList` and `commitBaseClassification` enable the history view.
Send `checkout.commits.list.request` with a registered active workspace
`cwd` and `requestId`. The matching response includes `baseRef` and
`commits`, with `isOnBase` and `isOnRemote` on each entry. The host uses
the saved base where available and only local Git refs. It includes up
to 512 workspace commits and ten context commits starting at the merge
base. Over-limit requests return an error rather than a partial list.

`checkout.commits.file_diff.request` adds `sha` and a workspace-relative
`path`. The response contains a first-parent patch, including the source
of a rename. A missing path or a binary-only change returns a null file
without an error. Text patches are limited to 256 KiB. Four history reads
can run on a host at once. Changes to the active registration, exclusions
or policy during a read invalidate its result.

## Remote Git

`checkout_push_request` and `checkout_pull_request` take only the checkout
`cwd` and a stable `requestId`. The host resolves the current branch and
the sole HTTPS or SSH origin locally. It requires an active, trusted
registration, configured Git, `forge.allowNetwork` and current access.
Push additionally needs `forge.allowWrites` and edit authority. No request
can supply a remote URL or refspec. Push sends only the prepared commit to
the same branch, without force or tags. Pull requires a clean tracked
checkout and permits only a fast-forward to the verified origin commit.
On a lost response, repeat the identical ID and fields. An unconfirmed
outcome never initiates another transfer. Inspect both refs before retrying
with a fresh ID.

## Local merges

`checkout_merge_from_base_request` merges a local or cached base commit
into the selected checkout without fetching. It checks cleanliness by
default. `checkout_merge_request` merges the source branch into a separate,
registered checkout of the local base. Use `strategy: "squash"` for a
single-parent commit. Both routes accept `cwd`, optional `baseRef`,
optional `requireCleanTarget` and a stable `requestId`. A stored worktree
base must agree with the selection. A matching display name is accepted.

Merging into the base requires current write authority for both checkouts,
including on replay. It refuses tracked edits or staged work in the target;
with `requireCleanTarget: false`, unrelated untracked files may remain.
Both directions reject overlapping ignored and untracked paths. Neither
direction switches branches. A `MERGE_CONFLICT` leaves the unresolved
index and files in the target for review. Use the same request ID after
disconnect; a pending result does not reissue Git.

## Cached checkout status

Send `checkout_status_request` with an absolute registered checkout
`cwd` and nonempty `requestId`. The daemon reads local references only.
`upstreamState` distinguishes tracked, gone, unknown and none. The
legacy `aheadOfOrigin` and `behindOfOrigin` fields compare with the
actual tracked branch. Missing counts are null. `aheadBehind` instead
compares with the selected base. The display label, stored base and
resolved comparison are separate fields.

The response includes a canonical HTTPS repository link for recognized
origins, never the configured Git URL. Push and pull suggestions require
a supported origin, matching branch, trusted workspace, configured Git
and current operation grants. A first push is possible without tracking.
The host filters notifications for each recipient. An explicit forge
refresh can also request network facts under the permissions below.

## Checkout forge reads

With an active registered checkout, use `checkout_pr_status_request`,
`pull_request_timeline_request`, `forge.search.request` or
`checkout.forge.get_check_details.request`. The older `github_search_request`
and `checkout.github.get_check_details.request` are GitHub-only. Search
supports optional `kinds` and a limit of 1 through 50. The host resolves
the workspace, checks the requested method and `forge.inspect`, and checks
them again before delivery. Eight reads may be pending per connection,
with at most sixteen running per host. A changed registration, configuration
or grant can invalidate a pending reply.

Manual refresh can include `prStatus` on `checkout_status_update` when
the host allows network access and both the caller and the subscriber
can read pull requests. A caller with only local access starts no forge
tool. Subscription IDs and visibility are specific to each connection.
An unavailable PR result does not suppress a valid local checkout update.

## GitHub pull request writes

Use a stable `requestId` with each write. All four requests require the
registered `cwd`, a trusted workspace, explicit forge networking and writes,
and current permission for the operation, forge inspection and editing.

- `checkout_pr_create_request` accepts `baseRef`, `title` and `body`.
  The published origin branch must match local HEAD. Base selection
  defaults to the stored worktree base, then the repository default.
  The default title is the head branch. A confirmed result includes
  the PR number and canonical HTTPS URL.
- `checkout_pr_merge_request` requires `mergeMethod` of `merge`, `rebase`
  or `squash`. Both the local branch and commit must identify the same PR.
- `checkout.forge.set_auto_merge.request` and the older
  `checkout.github.set_auto_merge.request` take `enabled`. Supply the
  merge method only when enabling. These currently target GitHub.

On a lost reply, reconnect and send the identical request with the same ID.
A pending or unconfirmed outcome is reported as unknown. Check the actual
PR before issuing a new operation. An existing ID cannot target new input.
The host flags `forgeSearch`, `forgeCheckDetails`, `githubCheckDetails`,
`checkoutForgeSetAutoMerge` and `checkoutGithubSetAutoMerge` signal wire
support, not permission to access a repository. The status payload includes
both legacy GitHub fields and `forgeSpecific`. Unavailable merge settings
and untrusted checkouts do not advertise merge readiness.

## Discard selected changes

`checkout.discard_changes.request` accepts `cwd`, a stable `requestId`
and `paths`: 1 to 128 distinct literal checkout-relative filenames (4,096
bytes per path, 24 KiB combined). The host checks write and delete grants
for every file. It keeps a recovery stash labeled `pilsner-discard:`.
An identical replay after a restart cannot discard newer edits. Before
discarding, unstage unrelated changes. The first implementation refuses
directories, ignored files, symlinks, staged deletions, conflicting entries,
nested checkout registrations and content conversion filters. A checkout
needs an existing commit and a configured Git identity.

To recover, find the entry with `git stash list`, inspect the saved
paths with `git stash show --include-untracked` and apply the selected
stash with `git stash apply --index` in a clean checkout at its original
base. Keep the recovery stash until its contents have been verified.

## Stash operations

`stash_list_request` defaults to entries labeled `paseo-auto-stash:` for
compatibility. Pass `paseoOnly: false` to include manual entries. Always
use the original zero-based `index` as `stashIndex` in `stash_pop_request`,
even in a filtered list. `stash_save_request` includes untracked files
and accepts an optional branch label. Pop applies the worktree changes
without reinstating the original staging state. A merge conflict keeps
the stash and reports `MERGE_CONFLICT`. Listing is limited to 256 entries.
Whole-checkout operations refuse protected descendants and unsupported
external filters. Mutations share the graphical editor and Git write lock.

Retry a lost reply with the original `requestId` and parameters. The
daemon checks access again and returns a completed operation's recorded
outcome. It refuses to repeat an unresolved save or pop. If the outcome
is unknown, inspect the stash list and Git status before taking action.
Other Git clients can still reorder the reflog.

## Workspace downloads

On Linux x86_64 and aarch64 with procfs, a client without an HTTP
endpoint can request a larger read over the session. Negotiate
`binary_chunking_v1` and send `file_explorer_request` with `mode: "file"`,
`acceptBinary: true` and an explicit `maxBytes` above 8 MiB. The lower of
64 MiB and the requested limit applies. The default editor preview limit
remains 8 MiB. The session owns up to two reads. Each sends FileBegin,
up to 64 KiB per FileChunk and FileEnd after verifying the final digest.
The request ID distinguishes interleaved transfers. A matching
`ifRevision` returns a JSON `notModified` response. On a truncated or
changed read discard the partial bytes; the error response has the same
request ID and no FileEnd follows. Disconnect releases the stream.

An authenticated session sends `file_download_token_request` with
`requestId`, the registered checkout's absolute `cwd` and a relative
`path`. Its `file_download_token_response` echoes these fields and returns
`token`, `fileName`, `mimeType`, `size` and a null `error`. On refusal the
metadata and token are null and the error is safe to display. The host
derives the workspace ID from the checkout, ignoring caller assertions.

Use `GET /api/files/download?token=...` within 60 seconds. Success returns
an attachment with a UTF-8 filename and private, no-store caching. GETs
without a token return 400; spent, expired and revoked grants return 403;
an unavailable or replaced file returns 404. A busy reader pool returns
429 without spending the token. A HEAD request does not redeem a grant.
There are at most 64 pending grants per host and eight concurrent inspections
or transfers. The host reads in chunks up to 64 KiB. Pending grants are
not persisted. There is no partial or resumed download; request a fresh
grant after an interruption. Linux x86_64 and aarch64 with procfs are
supported by the reader. Other platforms refuse issuance.

## Bundled skills

On Linux, `skillManagement` and `pilsnerManagedSkills` identify the local
owner flow. The `agent.skills.` operations are `get_status`, `reconcile`,
`save_selection`, `uninstall` and `import_legacy_selection`, each with
`.request` and `.response` and a correlated request ID. A selection is
`{"mode":"all"}` or `{"mode":"custom","skills":["pilsner-help"]}`.
The available names come from the executable, never from a request path.

Status reports the available and installed names and the pending add,
update and delete operations. Reconcile adds or repairs selected copies
without deleting anything. To remove deselected entries, submit the same
save after reviewing the returned `confirmationRequired.removals`, passing
them as `confirmedRemovals`. Uninstall preserves the selection. Explicit
legacy import translates known names and only sets an unset selection.
It neither installs files nor reads the former application home.

## Hub CLI authorization

`POST /api/v1/cli-authorizations` starts a ten-minute request. The CLI
checks that the returned approval URL belongs to the selected Hub and
prints that URL with the user code. The browser posts an explicit decision
and grant list to `/api/v1/cli-authorizations/decision` using the approving
organization's key. `POST /api/v1/cli-authorizations/poll` uses the separate
device code. Pending clients honor the advertised interval and slow-down
responses. One poll can collect a credential. A later poll reports
`disclosed`; denial and expiration do not return a key.

## Hub enrollment

`POST /api/v1/daemons/enrollment-tokens` requires `daemons:enroll`
and returns 201 with `token` and an RFC 3339 `expiresAt`. The issuer
determines the organization. One Pilsner connector may redeem this grant
at `POST /v1/workers/enroll` with `{name,workspaces?}` and receive
`{id,token}`. Omitted or empty workspaces allow only presence. Invalid,
expired and spent tokens return 401. Duplicate names return 409 without
spending the token. The Pilsner connector polls for leases; this does not
implement the upstream persistent daemon socket.

An authenticated worker can inspect its own registration with
`GET /v1/workers/{id}`. The response contains `id`, `name`, `workspaces`,
`grantRevision` and nullable `lastSeenMs`. Reading does not refresh presence. A matching
worker credential can repeat `DELETE /v1/workers/{id}` after a lost reply:
it returns 204 without duplicating the audit event. Revocation interrupts
pending or active jobs assigned to this worker without reassigning them.

`PUT /v1/workers/{id}/permissions` requires the matching worker credential,
`expectedRevision` and an exact `workspaces` array. For a nonempty set
include a fresh `enrollmentToken` from the same organization; omit it for
an empty set. A stale revision returns 409 before consuming the token.
Success returns the updated worker. Only actual changes increment the
revision. The saved connector pauses while a change is unconfirmed.

## Hub status and disconnection

On Unix, an authorized loopback owner can explicitly check the saved Hub
registration with `hub.management.daemon.get_status.request`. The host
advertises `hubRelationship` for the pinned SDK and `pilsnerHubStatus` for
the native flow. A connected response confirms the registered worker ID,
name, exact workspace grant and revision. It does not mean the connector
is currently polling. Pending changes or an unverifiable grant report
`reconnecting` with no permissions; no registration reports `not_connected`.

With `pilsnerHubDisconnectAfterStatus`, review the origin and reuse that
status response's request ID on `hub.management.daemon.disconnect.request`
on the same socket within 30 seconds. A new status check supersedes the
previous observation. A disconnect attempt consumes it. Another attempt
requires a new status check with a fresh ID. An unchanged registration
and HTTP 204 from Hub are required for normal removal. A lost response
does not clear local state. Explicit `force:true` forgets the local record
without contacting Hub and returns a warning. Devices uses normal removal
only. Enrollment, grant and disconnect share this same one-use review.
A receipt alone never authorizes another action.

With `pilsnerHubEnrollAfterStatus`, a local owner can use an absent status
review for `hub.management.daemon.connect.request`. Pass a canonical
`hubUrl`, a one-use Hub enrollment `token` and `permissions:[]`.
The resulting worker has no workspace access. The host reserves a new
name, redeems once, checks the exact ID, name, empty grant and revision
zero, then publishes its private registration.

With `pilsnerHubGrantWorkspacesAfterStatus`, send
`hub.management.daemon.permissions.update.request` with `grant:["hub.execute"]`,
`revoke:[]` and `pilsnerWorkspaceGrant:{workspaceIds,enrollmentToken}` after
a fresh status review. The separate operator token must authorize the same
organization. Choose 1 to 16 distinct, active, non-background workspace
IDs. This path sets the first grant only. It does not extend an existing
allowlist or imply connector-level provider or workspace permission.
With `pilsnerHubRevokeExecutionAfterStatus`, send the same method with
`grant:[]`, `revoke:["hub.execute"]` and no extension to remove execution
while keeping the worker. A change that cannot be confirmed leaves the
connector paused. See [recovery](recovery.md).

## Worker idle observations

A worker sends `x-pilsner-agent-idle: 1` on a claim to receive jobs with
an `idle_timeout_ms` value. The project binding header is still required
for a project job. Jobs without idle limits omit the field. On a verified
running report, the connector may include both `x-pilsner-agent-state`
(`active` or `idle`) and `x-pilsner-agent-sequence` (nonnegative integer).
It must identify the same local agent and omit output. An ordinary lease
heartbeat has neither header. Repeated state at the same cursor does
not extend the deadline, and a cursor moving backwards is rejected.
The Hub clock determines expiry, including during connector downtime.
The run detail response can include `idle_deadline_ms` while an idle
timer is armed. Once a run is timed out, `timeout_kind` reports `idle`
or `runtime`; neither field exposes raw worker output.

## Manual trigger selection

`GET /api/v1/triggers` accepts the optional header
`x-pilsner-trigger-revisions: 1`. With it, each entry includes the
`revisionId` of the exact YAML returned by that query. The ordinary
response retains the upstream shape. The CLI uses this UUID as
`expectedVersionId` when a user selects a trigger or supplies answers
interactively. A changed definition returns a conflict before Hub accepts
the run. Servers without this extension cannot provide that automatic
check. Explicit version pins and delivery keys remain available to scripts.

On the first page, clients can also send a single
`x-pilsner-project-workflows: <slug>` header. With the same validation
scope, Hub returns a sibling `projectWorkflows` array: each entry has
`name`, `revisionId` and the project's typed `inputs` for that workflow.
No project files, prompts or worker bindings appear in that array. A
missing project or grant yields an empty array. Hub omits workflows with
changed grants and names shadowed by a standalone trigger. An unrequested
listing, a continuation page or a legacy Hub has no project array.
Selecting a workflow or answering an input pins the request to the shown
revision. Keep that revision and the delivery key together on a retry.

## Project runs in Hub

Named project agents may include a model, mode and thinking option ID.
Installation includes them in the compiled trigger revision, and dispatch
copies that revision's agent configuration to the run. A later installation
cannot change a queued run's settings. A connector must independently
allow the requested mode and thinking option for the provider.

`POST /api/v1/configurations/validate` is read-only. The corresponding
`/install` endpoint returns one active version UUID for the entire set
of 1 to 32 manual workflows and their shared Hub configuration. Each
workflow declares 1 to 16 steps with unique IDs. File paths and declared names must be
unique. File order does not affect version identity. Both endpoints
accept an organization `configure` key or the respective narrower scope.
`POST /api/v1/manual-runs` requires a `dispatch` key, accepts that UUID
as `expectedVersionId` and returns a receipt, run ID and workflow status.
Reuse one delivery key across retries. A changed body conflicts.

For multiple steps the public identifiers cover the entire sequence. Worker
claims carry a different, stable job UUID per step in `run_id`. Report using
that UUID and its lease token, never the public run ID. Identical terminal
reports are inert; a changed retry conflicts. Only a successful step may
advance. The earliest of the workflow deadline, step deadline and active
idle deadline bounds the lease. A workflow deadline wins ties. Run detail
adds `sequence.steps` (ordered `id` and `status` only) and zero-based
`sequence.active_position`, null when none is active. List rows and legacy
single-step details omit this object.

For a sequence job, a worker advertising `x-pilsner-execution-mcp: 1`
can receive `execution_mcp: {path,token}` with its claim. The relative
path must match `/agent-executions/{jobId}/mcp` at the same Hub origin.
Use that bearer only on JSON POST requests to this path. It cannot claim
work or renew a lease. Other jobs keep the ordinary report protocol.
Expiry, worker revocation, binding changes and claim replacement apply
independently of TCP connection state.

This stateless endpoint accepts one JSON-RPC 2.0 message per POST, up to
128 KiB. It supports initialize (2025-03-26, 2025-06-18 or 2025-11-25),
notifications/initialized (empty 202), ping, tools/list and tools/call.
The sole tool is `finish_execution`. Send empty arguments for an untyped
step or exactly `{"output": ...}` matching the declared schema. Bad arguments
produce `isError: true` with `_meta.pilsnerError: "invalid_output"` and
leave the job active. An identical accepted call is inert; different
arguments cannot replace a result. The connector can report a failed
step on explicit validation failure. An ambiguous response is not such a
failure. See [recovery](recovery.md#unconfirmed-hub-changes).

A project step's `prompt` accepts a string or an ordered array of 1–1,024
objects containing exactly one string field: `text` or `include`. Include
names such as `partials/common.md` are relative to `.paseo/workflows/`.
The matching `files` entry carries the full repository-relative path and
UTF-8 text. Include each referenced file exactly once, with no extra files.
Hub never reads a server-local file for an include. The bundle admits
100 unique partials, paths of at most 512 ASCII bytes, 128 KiB per file
and 256 KiB for the JSON request. Pilsner rejects encoded names, backslashes
and noncanonical segments rather than normalizing them. The step joins
blocks with a single LF, with no trimming or recursive includes, and must
fit within 64 KiB before and after expression substitution. Included files
are part of revision identity.

Project workflows accept up to 128 uniquely named top-level `inputs`.
Rules declare `type` (string, number or boolean), optionally a nonempty
`choices` list and either `required: true` or a matching `default`.
Prompt references can appear in text or included files. Validation checks
the declared names and default expansion without requiring invocation
values. Manual dispatch accepts a scalar input object or leading
`name=value` prompt fields. Rejected project input creates no receipt
and a corrected request may reuse its delivery key. Environment and agent
selectors can use finite string choices, with at most 256 combinations per
step. The selected bindings and rendered prompts are pinned to the run.
The combined workflow limit is 512 KiB before and after substitution.

A step may declare `output.schema` using the bounded object subset described
in the Hub README. A local `$ref` may name a single entry in the schema's
root `definitions` or `$defs` map. Escape slashes as `~1` and tildes as `~0`.
Hub validates all definitions, rejects cycles and external references, and
uses the expanded schema for route authorization, conditions, prompt paths,
worker claims and both completion paths. The authored bundle still defines
the revision. The original and expanded contracts must each fit in 16 KiB;
expansion does not bypass the eight-level schema depth limit. Validation
and installation return HTTP 422 with an issue at the step's output field
for an invalid contract (`invalid_bundle` and `invalid_configuration_bundle`,
respectively). Only workers advertising `x-pilsner-step-output: 1`
can claim such steps. The job carries `output_schema`; the successful
terminal report carries the JSON object in `output`. The receipt ACK
confirms processing, even when the result fails validation. Read workflow
status to distinguish success from failure. An exact retry of a rejected
result is inert. A replacement report conflicts. The connector reads
contiguous events only from the original submitted turn and does not send
later conversation text. The server checks the contract before making
the next job available. Direct paths in subsequent prompts resolve once;
output selectors can choose only a previously authorized route. Required
boolean and enumerated or constant string fields provide finite choices.
Hub stores correlated environment/agent pairs and checks the exact worker
and grant again at selection. A returned value can never add a grant.

Computed selectors can use named expressions, finite string choices and
booleans. An optional input without a default adds a null choice. The
compiler follows aliases and checks all branches, including the right
operand of a fallback. It rejects prompt text, context, numbers, unbounded
fields and undeclared destinations. Both selectors share the same input
and output assignments (at most 16 distinct dependencies, 256 assignments
and 32,768 expression-node visits across assignments). A missing stored
pair set authorizes no computed route. Input-only expressions select the
worker at admission. Output dependencies pin all candidates until selection.

Manual workflow steps can set `if` to an expression string. Only declared
inputs, the manual prompt and context, and earlier schema-declared outputs
are addressable. Both the raw expression and the `${{ ... }}` form are
accepted. The evaluator limits source to 4,096 bytes, 512 tokens and depth
32. A false condition skips prompt rendering and dispatch. Reading a missing
output fails the step without disclosing the value; short-circuited operands
are not read. An all-skipped run succeeds with zero attempts. Its receipt
replays like any other run. Activity exposes step IDs and states, including
one guarded step, and omits conditional expressions and input values.

Project workflows may define up to 64 named scalar expressions under
`values` (64 KiB of source in total). A condition or prompt can refer to
`values.name`. Hub checks the full dependency graph for cycles and checks
each name again against the outputs preceding its use. Shared dependencies
are evaluated once per projection. The final JSON object is limited to
1 MiB. If any final value cannot be composed, Hub fails the run without
publishing a partial object, even when all candidate jobs were skipped.

Inline expressions inside project prompt text use the same syntax and
declarations. Templates with inline expressions admit up to 128 expression
and named-value terms combined. They share the evaluation budget and
the 64 KiB rendered prompt limit. Inputs, event text and earlier results
are data even if they look like template expressions. Single-step
expressions use the same pinned input and receipt path as longer runs.

A connector advertises `x-pilsner-project-binding: 1` on its authenticated
claim. Only such a worker can receive a project job. Hub sends the
operator-provided `expected_cwd` in the job, and the connector compares it
with daemon workspace inspection before executing. Older workers can
still claim standalone work. A recent poll is a routing signal, not proof
of a live provider or a successful turn.

Retries resolve the original project receipt before looking up a new
standalone trigger. A different request body or expected revision cannot
reuse it. Hub rechecks project authority before accepting a worker renewal
or completion. A changed grant returns 403 and records an interruption;
further reports with the invalidated lease return 409. Activity displays
the project slug and workflow from the actual run revision.

## Background work and heartbeat summaries

`agent.background_work.list.request` takes a registered `agentId`.
Subscribe to `agent.background_work.update` through the per-socket event
subscription. An update replaces the whole agent inventory, including
when the last item disappears. Inventory reads use local schedule and
watch state; they do not run agents or contact a forge. A heartbeat
counts in the workspace sidebar without making the workspace active.
Background, archived and internal agents do not contribute to that count.

Claude background task snapshots and Oh My Pi v1 status rosters also
contribute to the current turn's inventory. Native rows have no stop
capability. Their public IDs and first-observed timestamps survive a
description change but not removal or a different turn. Their native
keys and command arguments are not part of the projection. Session
loss clears the in-memory roster. No provider is started by a list read.

The local automation owner may receive `canStop` and a `stopToken`.
Send the agent ID, item ID, current token and request ID to
`agent.background_work.stop.request`. The host checks the active record
again before removing it. Recreated watches and reactivated heartbeats
do not accept stale tokens. Shared password sessions cannot use a token
to stop an item through this route. A stopped watch withdraws its own
undispatched notices and leaves unrelated pending work intact.

When `pilsnerHeartbeatSummaries` is advertised, the agent panel sends
the same flag on `schedule/list`. This lists active and paused agent
schedules without their prompts. A single space satisfies the older
required prompt field. Never use those rows as edit state. The separate
schedule management query still returns full authorized records. Agent
targets use the same UUID represented in the local `agt_` identifier.

## Scheduled run workspaces

MCP `create_schedule` accepts a boolean `archiveOnFinish` (default `true`).
`update_schedule` can change this and `isolation` for later runs.
The default, `local`, creates a separate workspace and agent sharing the
source directory. With `worktree`, a registered Git project gets a new
branch and checkout under the daemon home for each run. The daemon uses
the usual local worktree base selection, without fetching, invoking setup
commands or copying ignored files. The schedule history
records the IDs returned by the daemon. A successful dispatch means the
host accepted the work; inspect the agent to determine its outcome.

With `false`, the run workspace stays available. With `true`, the first
terminal result for the scheduled message can archive the run workspace
and agent together. The daemon checks both archive permissions again
and keeps the workspace if scripts, other user agents, queued work or an
unresolved rewind require attention. It never deletes the directory.
Pilsner retains the checkout and branch for recovery, including after
automatic archive. This differs from the pinned worktree removal case.
Restoring an archived workspace does not arm automatic archival again.
Schedules saved without this option before the migration keep their
previous target behavior. Existing-agent heartbeats do not create or
archive workspaces.

For a graphical new-agent schedule, `schedule/update` accepts a nested
`newAgentConfig`. Change the registered `cwd`, `provider`, `model`, `modeId`,
`thinkingOptionId`, `isolation` and `archiveOnFinish` for future invocations.
Omitted choices remain unchanged. Null clears an optional model, mode or
thinking choice. Top-level `maxRuns` and RFC 3339 `expiresAt` can also be
cleared with null. The daemon validates the entire patch and checks
permissions on resolved resources before writing. A request ID cannot be
reused with different input. Changes do not modify previously created agents.

Hosts advertising `pilsnerScheduleRelativeExpiry` accept `expiresIn` on
schedule creation and update. Supply either this duration or an absolute
`expiresAt`, never both. Because the host sets the deadline once when it
commits the request, replay with the same key cannot extend the deadline.
The CLI refuses relative expiry on older hosts before sending a mutation.

The legacy MCP `every` update is accepted only when the interval maps
exactly to five-field cron. A blank `every` or `cron` counts as omitted.
Editing the cadence preserves the previous IANA time zone unless the caller
explicitly supplies a new one with a cron expression.

## Change-request worktrees

For MCP `create_workspace`, set `isolation: "worktree"`, `mode: "checkout-pr"`
and a positive `prNumber`. Omit branch options. Set `forge` for a self-hosted
origin. Valid names are github, gitlab, gitea, forgejo and codeberg. A
WebSocket client can send a worktree source with `action: "checkout"`
and `checkoutSource: { kind: "change_request", number: 12, forge: "github" }`.
The registered repository must have a single origin. The host authorizes
worktree creation and fetch, then checks out the exact advertised commit
with detached HEAD. A replay uses the saved checkout even if the change
head subsequently moves. Automatic setup and copying ignored files are
blocked for change requests, including from a trusted source repository.
The local owner may explicitly start setup only after trusting both paths
and reviewing the immutable head. See [workspace configuration](workspace-config.md).

## Prompt modes

Pass `sessionMode` to MCP `send_agent_prompt` or WebSocket
`send_agent_message_request`. A queued mode takes effect when the prompt
is claimed and stays in effect for following turns. It cannot steer a
running turn into another mode or move a queued setting to another
provider. Delegated changes must follow the recipient profile's explicit
`agentModeTransitions`. The host checks current authority at dispatch;
denial leaves the prompt held and the previous mode intact.

## Private launch instructions

Supply `settings.systemPrompt` on the MCP `create_agent` tool,
`config.systemPrompt` in a graphical agent creation request, or
`systemPrompt` to `agent.create`. Use `pilsner rpc agent.create -` to
supply the JSON via stdin. The host trims surrounding whitespace and
rejects empty text, NUL bytes, input over 32 KiB and non-Codex adapters.

The host stores the text alongside the agent in the private database.
Ordinary listings, queue entries and creation replies omit it. Reusing a
creation key with changed instructions conflicts. A different provider
profile cannot inherit them. For a configured agent, the Codex adapter
reads the workspace's resolved developer instructions before start,
resume or rewind and places them before the additional text. If it cannot
read that configuration, the launch fails. An agent without custom
instructions skips this lookup. The provider receives this text;
it is not a place for passwords.

## Swarm measurements on a paired host

An eligible local owner can discover measurements when the source advertises
`pairedSwarmMeasurements: 1`. Send `workspace.swarm.measurements.request`
with the source `workspaceId`, destination `serverId` and `requestId`. The
response identifies the local registration. Each item has its own destination
workspace, experiment ID, title, baseline commit and opaque binding. Never
substitute the source workspace for the destination workspace.

In Swarms, choose a paired experiment, allow both hosts in the workflow
policy, and confirm the selected measurement in Execution and evidence.
The destination must already have an eligible local experiment pinned to a
commit, using the built-in source byte count. Its Interact device must have
an Editor grant for that workspace. The source cannot supply an executable,
change the evaluator, or spend a provider budget. A new registration,
definition or grant requires a fresh selection.

Review the run in Research on the destination. Only Keep releases a byte
count to the source. When workflow evaluation is required, record it on
the source before the next step can run. Owner inspect responses expose
`pairedMeasurementStates` by attempt ID. Reconnect checks the same receipt
without repeating launch. During a stop, `canceling` means confirmation is
pending; `stopUnconfirmed` means check Research on the original destination.
A stopped workflow never releases its dependent steps.

## Interact invitations and workspace access

An owner connection that negotiates `pilsnerInteractPairing` can request
`daemon.interact_pairing.review.request` with its exact `serverId` and
`scope: "interact"`. The reply identifies the relay origin and a one-use
`reviewId`. The same socket must confirm with
`daemon.interact_pairing.create.request` within two minutes. Replacement
reviews, relay reconfiguration and reconnects invalidate the old approval.
Only the correlated caller receives the ten-minute invitation. The ordinary
pairing offer remains Observe-only.

With `pairedWorkspaceMembership`, `listPairedWorkspaceDevices(workspaceId)`
returns eligible Interact devices, their current workspace memberships and
the directory being reviewed. `changePairedWorkspaceMembership` takes the
workspace ID and reviewed selection. Include the exact device ID, label and
grant timestamp, workspace name and directory, prior membership ID, role,
revision and active flag. Use explicit nulls for absent membership fields.
The requested role is `editor`, `admin` or null for revocation. Re-read the
selection after a conflict. A workspace role does not change pairing scope.

On an authorized paired workspace, `workspace.memory.shared.access.request`
may return `exportGrant` for a Device Admin. Echo its membership ID and
revision in `workspace.memory.shared.export.request` after confirmation.
Reject mismatched workspace, request and grant IDs or revisions. The host
checks the live grant and policy before reading and again before returning
the projected records. An export receipt records the operation, never note
contents. An absent export grant does not disable permitted excerpt search.

## Registered destinations

On private Unix loopback listeners, a local owner or owner-bound desktop
ticket can negotiate `pilsnerPairedHosts`. The public SDK exposes
`client.hosts.list()`, `observe()`, `update(registrationId, patch)` and
`remove(registrationId)`. Get the opaque registration ID from the current
directory. Re-pairing invalidates earlier IDs. The patch accepts `label`
(null clears), a complete replacement `metadata` map and `enabled`. Changes
are atomic. Connection and identity replacement require an invitation via
the CLI. Removing a local registration does not revoke a remote grant.

The host rechecks directory access at delivery and checks the stored server
ID before committing a change. Observation is per socket, limited to four
streams, with a one-second poll for external updates while observed. An
unavailable or revoked observation closes the socket for reconciliation.
Last contact is a timestamp, not a persistent connection. Only **View
agents** opens a route from Devices. Directory access alone grants neither
`connectedHosts` nor multiplexing.

With `pilsnerPairedHostRoutes`, `hosts.client(serverId)` may explicitly
open a channel to a saved, enabled grant. The local socket
owns its route ID, with at most four channels per socket and 32 per
process. The relay authenticates the pinned device before the nested
hello; the nested session accepts no credentials or secondary hop.
Closing the child, its parent or the grant ends that session. Observe
`routeSignal` on the child to discard its contents. A replacement grant
requires an explicit new open.

Observe permits active agent and workspace list and detail, projected
timeline pages and ping. Directory queries are capped at 4 KiB and pages at
100 entries, subject to the 96 KiB protected record limit. No subscriptions,
canonical history or management requests cross this channel. Binary
envelopes are decoded separately from local terminal and upload frames;
an unsupported payload closes only the addressed child channel.

The nested handshake advertises `workspaceMultiplicity` so the SDK uses
workspace requests even when several agents share a checkout. Directory
continuations belong to the original query. The Devices view requests
30 agents at a time and keeps up to 32 previous positions. Changing
directory pages clears the selection and unsent draft. Refreshing after
new activity rechecks the front page once if the selected agent moved.

Use a cursor-free timeline tail, then `before` the returned start or
`after` the returned end. Both bounds are exclusive. Cursors belong to
one agent; a stale epoch or gap requires a reset. A page containing only
filtered events still carries the storage boundaries. Devices shows one
24-event page at a time, with explicit earlier and newer actions. It keeps
a draft on the same agent, clears old text on failure, and refreshes from
the latest page without sending.

An Interact grant with a destination advertising `pairedQueuePrompt`
also permits `send_agent_message_request` with `activeTurnBehavior: "queue"`,
an exact agent ID, nonempty plain text (12 KiB maximum, no NUL), a request
ID and a stable message ID. The message ID accepts 1-128 ASCII letters,
digits, hyphens or underscores. The destination checks the device again
inside queue admission. A receipt binds its device, message ID, agent,
queue intent and text; it confirms admission only. An exact retry on the
same grant returns that acceptance even after restart. A different body
conflicts. A broken connection can leave delivery unknown. Never retry
automatically under another ID or a new grant. There is no sender override,
attachment, steering, interruption or wait-for-finish on this channel.

With `pilsnerPairedHostJoin`, the local owner calls
`client.hosts.reviewPairedHostInvitation(invitation)` to prepare an
invitation without dialing. The `hosts.invitation.review.request` frame
takes `invitation` and `requestId`; the response carries that request ID,
`serverId`, `relayOrigin`, `expiresAt` (Unix milliseconds) and a one-use
`reviewId`. A new review replaces the previous one. The earlier of the
invitation expiry and two minutes limits this socket's review.
`dismissPairedHostReview(reviewId)` discards it. On explicit confirmation,
`addReviewedHost(reviewId, deviceName, label?)` sends `hosts.add.request`
with `input.connection` set to the review ID, a device name and optional
local label. This cannot replace a grant. A disconnected caller must
reconcile the directory before another attempt. Generic upstream
connection descriptors remain unsupported.

If `pilsnerPairedHostProbe` is advertised, an owner can call
`client.hosts.probePairedHost(registrationId)` to test one enabled pairing.
The `hosts.probe.request` session frame takes requestId and registrationId;
`hosts.probe.response` returns those IDs and a reachable boolean. The
six-second network deadline covers authentication and the peer status
request. Neither credentials, the relay address nor the peer's raw status
leave the daemon. This is a transient check, not a route or subscription.
Limit: two outstanding checks per socket and eight per process.

Use `pilsner host pair --name DEVICE --label DESTINATION` with the invitation
on stdin. The granting host sees the device name; the destination label is
local. To rename or remove the label use `pilsner host label ID LABEL` or
`pilsner host label ID --clear`. Pairing again without a label keeps the
old one and clears the previous connection result.

Use `pilsner host inspect ID` for the local registration and metadata;
adding an agent ID as a second argument still requests that agent on the
paired machine. Use `pilsner host update ID --label Build --meta team=ci`
to change the local registry without contacting the remote host. Repeated
assignments use the last value, followed by all `--remove-meta KEY`
operations. A label and metadata change commits together. The registry
allows up to 64 keys and 64 KiB of encoded metadata. Labels and metadata
never change the pinned identity, connection, or scope.

Use `pilsner host add - --name DEVICE --label Build --meta team=ci` with
an invitation on standard input to add a new registration. The registry
allows only one concurrent invitation redemption across local processes.
It refuses an existing registration before contacting the peer; explicit
re-pairing remains separate. A lost response after remote redemption
may still require grant inspection and another invitation.

`pilsner host disable ID` pauses new connections and outbound requests
on existing links. Work previously accepted is not cancelled. Use
`pilsner host enable ID` to resume with the same grant and identity, or
`pilsner host rm ID` to forget the local registration and return its
public details. The older `remove` command keeps its boolean result.

The MCP `list_hosts` tool reads registrations without dialing, creating
a registry or upgrading its schema. It omits endpoints and device details.
For 60 seconds after an actual connection or request it can report
`recently_reachable` or `recent_attempt_failed`. The latter does not prove
that a machine is offline. An unknown, expired or future result is null.
The local `disabled` state overrides any cached reachability observation.

Use the exact `serverId` from `list_hosts` on `list_agents`,
`list_workspaces`, `inspect_workspace` or `get_agent_status` for a
one-shot host-level MCP read. Omit it for the usual local tool. With the
local ID the reply adds that ID to the local result. On a paired server
use the full resource ID and active foreground records only. Both
Observe and Interact permit this subset. Requests are limited to 4 KiB
and lists to 100 rows within the existing protected message limit.
There is no nested selector, mutation or automatic connection replacement.
The destination supplies a separate, public projection; a status snapshot
includes the agent ID, workspace, directory, title, provider, model and
lifecycle state. The public reply identifies the responding server.

A host-level `get_agent_activity` call with a paired selector takes an
exact agent ID and 1-100 updates (default 20). The receiving daemon checks
history access independently. Only visible user and assistant text is
eligible. It scans at most 4,096 recent live rows. `updateCount` is the
number of selected public source updates before coalescing, not a count of
private events. Omitted or clipped text is marked. Internal workspace
and directory checks are not included in this response.

For a paired write call `send_agent_prompt` from a host-level MCP session
with the exact `serverId`, `agentId`, `prompt`, `activeTurnBehavior: "queue"`
and an explicit `idempotencyKey`. The destination must advertise
`pairedQueuePrompt` and the registration must grant Interact. No steering,
interruption or implicit sender is supported. The manager reserves one
message ID for this request and registration before sending. If the reply
is lost, retry the exact request with the same key, including after restart.
Every attempt checks current authority. A changed prompt or replacement
registration cannot reuse that key. A `deliveryStatus: "queued"` receipt
confirms admission only; check agent status separately for progress.

## Voice output

Speech is opt-in. Configure the executable in the owner's home config.json,
never in a project's configuration. One example for a locally installed
eSpeak NG is:

    { "voice": { "executable": "/usr/bin/espeak-ng", "args": ["--stdout", "--stdin"] } }

The host starts the executable directly and writes the trimmed text on stdin.
It expects one mono, signed 16-bit PCM WAV on stdout within 15 seconds,
at most 12 MiB. Command arguments are fixed by the owner. The command
receives the text, so choose a trusted synthesizer. Omitting the stanza
disables synthesis. The host announces `features.pilsnerVoiceOutput`;
this flag does not advertise microphone input or transcription.

Send `set_voice_mode` with `enabled: true`, an active `agentId` and a
`requestId`. Check `accepted` and `error` on `set_voice_mode_response`.
The connection can select one agent at a time. A second physical socket,
even one using the same logical client ID, cannot take over that agent.
Send `enabled: false` to release the binding.

An opted-in `pilsner-mcp --voice-tools` companion with a matching workspace
and agent exposes `speak`. It accepts one `text` field from 1 to 4,000 UTF-16
units after trimming. The companion uses `pilsner rpc voice.speak -` with
JSON on stdin, sends progress every ten seconds when a token is supplied,
and waits for the result. There is one outstanding utterance per listener
and a five-minute overall host deadline. The host delivers an `audio_output`
with a fresh `id`, base64 WAV bytes, `format: "wav"` and `isVoiceMode: true`
only to the selected connection. Reply with `audio_played` and the same ID
when playback is complete. A reply proves client acknowledgment, not that
a human heard the audio. Abort with `abort_request` to retain the binding.
A disconnect, disable or agent change cancels the pending utterance.

## Dictation

The host owner can configure an independent speech-to-text command:

    { "dictation": { "executable": "/absolute/path/to/transcriber", "args": [] } }

The command must read a mono signed 16-bit PCM WAV from stdin and write a
UTF-8 transcript to stdout. The daemon does not construct a shell command
or persist the audio. Choose a trusted adapter; it receives the recording.
The output limit is 128 KiB and the subprocess deadline is 45 seconds. The
host checks the installed command and policy before processing audio and
again before returning text. Dictation does not submit a prompt.

Check `capabilities.voice.dictation.enabled` in server_info. Start a
`dictation_stream_start` with a fresh dictationId and format such as
`audio/pcm;rate=16000;bits=16`. Each `dictation_stream_chunk` carries its
zero-based seq, the format and base64 PCM. An ackSeq of -1 means nothing
is contiguous yet. Only the first valid payload for a sequence is used.
Send `dictation_stream_finish` with the inclusive finalSeq. After acceptance
the server waits up to 60 seconds for gaps and transcription. A retry does
not extend the deadline. Silent audio yields an empty final transcript.
Use `dictation_stream_cancel` to discard an unfinished recording.

Set `dictationPartials: true` alongside `dictation` to opt in to previews.
The transcriber may receive multiple snapshots of the same recording.
After two more seconds of contiguous audio, an available worker can read
the entire ordered prefix (up to 30 seconds) and return a
`dictation_stream_partial` containing the dictationId and replacement text.
Never append previews together. Silence, busy workers and failed previews
can all suppress interim results. Finish cancels any pending preview,
including while waiting for a gap, and transcribes the complete recording.
Only the final reply is authoritative. The 30-second preview limit does
not shorten the final recording.

The daemon permits two streams per connection, eight recordings and two
transcriptions per process. Audio is limited to 8-48 kHz, 256 KiB per
decoded chunk, 16 MiB and 16,384 chunks per stream, and 256 positions of
reordering. Idle input expires after two minutes. On disconnect, the client
must start a new stream and replay buffered audio from sequence zero. The
host never routes results by logical client ID. Partial transcripts and
hands-free voice turns are separate from this final-transcript protocol.

## Hands-free conversation

Set `voiceInput: true` in the daemon configuration alongside both the
`voice` synthesizer and `dictation` transcriber. The default is off.
Check `capabilities.voice.voice.enabled` and wait for a successful
`set_voice_mode_response` selecting the intended agent. Unlike composer
dictation, **a nonempty transcript becomes a prompt**. Only the socket
which selected the agent receives input state and transcripts.

Send `voice_audio_chunk` with `format: "audio/pcm;rate=16000;bits=16"`,
base64 `audio` (mono little-endian signed PCM, up to 256 KiB decoded)
and boolean `isLast`. Do not include an agent ID. The daemon analyzes
20 ms windows. A voiced window has RMS of at least 500 and at least 40
samples of magnitude 400 or greater. Four consecutive voiced windows
start speech, retaining up to 200 ms including onset. A run of 660 ms of
quiet or an explicit last chunk finishes the utterance. Unconfirmed speech
is discarded. A recording exceeding 90 seconds is rejected, never truncated.

The daemon emits `voice_input_state` with `isSpeaking` at each boundary.
Speech onset cancels playback and requests interruption of the selected
agent's active turn. If stopping is denied, the recording is discarded.
At most two utterances are pending per binding. They share the process-wide
transcriber limit with composer dictation, and results are processed in
recording order. Before delivery the host checks the current command,
scope and authority again. It queues the recognized text through the normal
prompt path and sends `transcription_result` with `text` and `requestId`.
The prompt follows ordinary history retention. Audio stays in memory and
is passed to the configured transcriber, never included in error responses.

`abort_request` cancels pending recognition and playback and requests a stop
on the agent when input is enabled. Disabling voice, switching targets or
disconnecting discards outstanding input. After changing the transcriber,
enable the same agent again to refresh its binding. A new connection must
select an agent explicitly. Recordings do not replay across connections.
