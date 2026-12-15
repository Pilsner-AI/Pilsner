Pilsner's daemon can own a single cloneable `Indexer` for repository files and
rendered conversation records. Register canonical workspace roots by stable ID
using `register_workspace_with_exclusions`; include daemon state and other
paths that a client must not see in the exclusion set. An index holds a grant
to the registered directory identity. A directory replaced at the same path
needs to be removed and registered again.

Use `search` for ranked repository content, `quick_open` for paths, and
`git_snapshot` for cached branch, HEAD, upstream and dirty paths. Call
`refresh_git` to refresh the specified workspace explicitly. The native
watcher batches changes and applies them to affected paths; ignore changes
and watcher overflow rebuild the applicable index. Nested symlinks are not
followed. Hidden project files are included unless ignored or explicitly
excluded. Files over 128 KiB and non-UTF-8 or binary files are listed but not
content indexed. The text budget is 128 MiB per workspace for files, and
another 128 MiB for conversation messages.

The host feeds the conversation index through `index_conversation` or
`index_timeline_message`. The latter accepts the daemon's sequence, epoch,
visible role and message text. If an epoch changes, replay that conversation
under its new epoch. Indexes are in memory; the daemon should feed history
from its existing store after restart. No transcript file is opened by the
indexer. Timeline search counts occurrences in the supplied visible text.

Call the synchronous methods in a blocking worker when serving an asynchronous
socket. `subscribe` yields workspace-scoped file, Git and conversation changes.
`handle_wire` receives the authenticated workspace ID allowlist and an inner
session message. It returns a complete session frame for v0.21.3
`directory_suggestions_request` and `agent.timeline.search.request`. It also
handles these Pilsner requests; their response discriminator replaces the
`.request` suffix with `.response` and carries `requestId`, `result`, and
`error`:

| Request | Fields in addition to `requestId` |
|---|---|
| `pilsner.index.search.request` | `workspaceId`, `query`, optional `limit` |
| `pilsner.index.quick_open.request` | `workspaceId`, `query`, optional `limit` |
| `pilsner.index.conversations.request` | `workspaceId`, `query`, optional `limit` |
| `pilsner.index.git.request` | `workspaceId` |

Run the deterministic synthetic fixture benchmark with
`cargo bench -p pilsner-indexer --bench indexer`. It creates 20,000 files in
a temporary workspace, indexes 100,000 conversation messages, validates its
search results, and reports ingestion, search percentiles, and path update time.

The daemon registers active workspace indexes on demand and retains up to eight
workspace slots. Workspaces that resolve to the same directory share one file
and Git watcher, while conversation state is keyed by workspace ID. Directory
suggestions use the workspace's registered lexical path. The daemon home is
excluded, and archiving a workspace releases its slot; the shared watcher
stays live until the last alias leaves.

Native calls are `index.search`, `index.quick_open`,
`index.conversations`, and `index.git`. They take `workspaceId` and
optional `query` and `limit`. The browser accepts the equivalent
`pilsner.index.*.request` messages and `directory_suggestions_request`.
Conversation requests consume up to 1,024 committed SQLite text rows per
call, retaining per-agent cursors across requests until slot eviction.
Large workspaces can require more than one request to warm. Archived agents
and old epochs are removed on replay, and pinned agent timeline searches
continue to use the independent SQLite finder.
