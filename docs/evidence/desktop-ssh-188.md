# Desktop SSH transport

The active Electron entrypoint handles the SSH variant of the renderer's
transport commands. Each session belongs to the renderer that opened it.
Electron connects through a loopback socket with a one-use path and passes
the WebSocket byte stream to the local OpenSSH child. The SSH arguments
require strict host-key checking, disable agent forwarding, and direct the
stream to the remote loopback daemon port. Closing or navigating the owner
cleans up the socket and child. This path is separate from the Rust CLI's
remote `ssh-stdio` command.

The disposable Linux package was repacked as in
[desktop command installation](desktop-cli-188.md). The headless Electron
fixture uses a synthetic SSH executable and a real loopback WebSocket peer.
It checks host and port arguments, rejects an option-shaped host, round trips
both text and binary, observes session-specific IPC events, and verifies the
helper process was reaped after close. It does not invoke a remote account or
modify host keys. The successful run is in `desktop-188-ssh-electron.log`.

Run `node apps/workspace/scripts/smoke-desktop-ssh.mjs PACKAGE_EXECUTABLE`
under the workstation launcher and Xvfb. This qualifies the Linux packaged
SSH WebSocket path. Unix socket and Windows named pipe transports were not
exercised by this fixture.
