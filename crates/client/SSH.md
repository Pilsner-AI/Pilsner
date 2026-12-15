# SSH transport

Use `pilsner --host 'ssh://user@alias:22?home=/absolute/remote/home' ls`.
Omit the port to use OpenSSH configuration; omit `home` to use the remote
account's default Pilsner home. The remote account needs Pilsner on PATH and
an already running daemon in that home. The CLI does not upload a binary or
start a remote daemon.

OpenSSH handles host verification, agent use, identity selection and proxy
configuration. The SDK requires the host key to be known and uses batch mode.
Pilsner does not handle SSH passwords or read SSH keys or configuration files.
The fixed remote `pilsner ssh-stdio` command uses the remote CLI's existing
local daemon credential. That credential and any SSH key never travel back
to the initiating Pilsner process. An SSH user able to run the remote
command has that account's local Pilsner permissions.

The SDK accepts `SshTarget::parse(uri)` and
`Client::connect_ssh(&target, Path::new("ssh"))`. Keeping the returned client
allows multiple authenticated RPCs over one SSH connection.
`Client::close().await` sends EOF and waits, then terminates a child which
does not exit. Dropping the client also terminates the child. Frames use
a big endian four byte length and at most 4 MiB per message. The first
message is a versioned readiness record; requests retain their original
request IDs and operation keys. There is no automatic retry.

In addition to native RPC and finish waits, the bridge accepts one-shot
agent and workspace lookups, directory pages (up to 200 entries), projected
log pages (up to 100 entries), usage reports and schedule commands. On a
host with `pilsnerProjectedLogActivity`, `logs --follow` requests bounded
forward pages using the last confirmed epoch and sequence number. Supply
an absolute remote `--cwd` when creating a schedule. The daemon resolves
the registered workspace and rejects an ambiguous path. For a creation
or manual dispatch with an uncertain outcome, inspect the remote state
and reuse the same `--key` and arguments to recover the original receipt.
Directory subscriptions and synchronization are not part of this protocol.

`agent detach` requires `agentDetach:1` in the SSH readiness record and
`features.agentDetach:true` from the daemon. The bridge forwards only the
correlated exact-agent request. Launch-scoped clients resolve the target
inside the inherited workspace before sending it. This removes the parent
link; close an attached view separately with Ctrl+C.

The optional terminal extension keeps the version 1 JSON handshake. A
server advertises `terminalBinary:1` in its ready record. A supporting
client selects it with `{"type":"pilsner.ssh.enable","terminalBinary":1}`
as its first frame. Otherwise the session stays JSON-only. After selection
the high bit of the length marks a terminal frame; the remaining 31 bits
count the payload bytes. JSON frames retain their original encoding.
Use `Client::supports_terminal_frames()` before attaching. Only terminal
input (256 KiB) and resize (256 bytes) are accepted on the binary input
path. Output and replay travel in order with JSON acknowledgments.
Read streams with `recv_frame()` on a dedicated client. This extension
does not forward file uploads, diffs or arbitrary binary messages.

The pinned Paseo client uses OpenSSH's `-W` WebSocket relay. Pilsner uses
the same OpenSSH trust path but serves an explicit stdio protocol so it
can authenticate on the remote machine without copying a password.
Consequently the Paseo `daemonPort` URI parameter and its client-side
tunnel are not supported by this Rust transport. This implementation
expects a Unix-style remote command shell. The fixture executable in
`tests/ssh_journey.py` executes the fixed endpoint locally and never
contacts an SSH server.
