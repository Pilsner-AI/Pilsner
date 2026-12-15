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
dropping a session releases all of its subscriptions.

File content is bounded to 8 MiB. Directory duplication and recursive deletion,
upload and HTTP download tickets are outside this bridge. Git diffs use
bounded read-only commands, suppress external diff and text conversion drivers,
and refuse worktree diffs when the repository config defines a content filter.
Diff output is plain text; binary files are identified without text hunks.
Revision checks serialize bridge clients; a process writing to the file outside
the bridge can still race an editor save.
