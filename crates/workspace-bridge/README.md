This crate adapts the Paseo v0.21.3 file explorer, file editor and diff wire
messages to the native Rust workspace service. The protocol is Apache-2.0.

Share one `Bridge` per host so that revision checks and writes serialize across
connections. Keep one `Session` per authenticated WebSocket. Pass the unwrapped
session message, canonical workspace roots that the connection may access, and
any excluded roots (for example, daemon state). The client `cwd` must name one
of the granted roots; the client cannot add a grant. The host must enforce its
own read and write permissions before forwarding a request.

`Bridge::handle` returns `None` for other message types. `Frame::Json` already
includes the session envelope. Send the returned frames in order, with
`Frame::Binary` as native WebSocket binary frames. Use `Bridge::refresh` on a
bounded polling interval, such as two seconds, to report changes. Pass fresh
grants on each call. `Session::release` handles the shared release command;
dropping a session releases all of its subscriptions. Use `release_typed`
for legacy file and diff unsubscribe frames; their caller-assigned IDs can overlap.

`download::inspect` records a regular file's metadata and directory identities
without retaining an open descriptor. At redemption, pass fresh roots and
exclusions to `Download::reopen` and stream no more than the size in the grant.
The reader is independent of the editor's 8 MiB preview limit. It requires
Linux x86_64 or aarch64 with procfs. It cannot freeze concurrent edits to an
already open file.

Editor file content is bounded to 8 MiB. On Linux the explorer can duplicate
a folder and delete a nonempty folder. Both operations reject links, special
files, nested mounts, private staging paths and Git metadata, with a depth
limit of 32, a 10,000-entry budget and 128 MiB of file contents. Both
recheck SHA-256 digests to detect edits even when file timestamps are
indistinguishable. Copies publish under the first free sibling name (`folder copy`, `folder copy 2`,
and so on) without replacing another entry. Other platforms retain file
operations and empty-folder deletion. The host supplies nested project and
workspace roots, including archived registrations, as protected paths.

Git diffs use
bounded read-only commands, suppress external diff and text conversion drivers,
and refuse worktree diffs when the repository config defines a content filter.
Diff output is plain text; binary files are identified without text hunks.
Revision checks serialize bridge clients; a process writing to the file outside
the bridge can still race an editor save.
