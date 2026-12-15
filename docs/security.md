# Host access

Each host owns a separate private home. Keep it readable only by its operating
system account. The local CLI reads a per-run credential from the runtime directory.
The password file is configured by absolute path and must contain 12–256 bytes.
The owner password authorizes host operations including file changes, terminal
creation and agent execution. Only grant it to users trusted with that host.
Direct production connections need TLS at a reverse proxy or a private network.
Do not expose the loopback endpoint directly to the Internet.

A worktree isolates Git state; it does not isolate processes, files outside the
checkout or the network. The daemon controls workspace tool trust using its own
trustedWorkspaces list. Third-party application plugin installation is unsupported.
Hub claims require an explicit local workspace allowlist. Provider permissions and
capability support vary by adapter; never assume an unobserved event is approved.

Use a new empty home for import and inspect the dry-run exclusions first. Do not
put source homes, runtime data, logs, pairing links or installation credentials in Git.
