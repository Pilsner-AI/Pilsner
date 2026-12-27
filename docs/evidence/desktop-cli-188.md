# Desktop command installation

The active Electron entrypoint exposes install, status and uninstall through
its trusted desktop settings bridge. In a packaged build the source is the
bundled Rust CLI. On Linux the link is `~/.local/bin/pilsner`. The installer
does not replace a foreign command. An existing Bash setting stays intact and
the `PATH` line is added at most once. Uninstall removes only the matching
link and leaves the shared `PATH` line in place.

For qualification, the Linux package in `evidence/keys-180-desktop-package`
was copied into a fresh SSD scratch directory. Its ASAR was extracted and
repacked with `apps/desktop/launch.cjs` and `apps/desktop/cli-install.cjs`.
`apps/workspace/scripts/smoke-desktop-cli-install.mjs` ran inside Xvfb with a
disposable home and desktop profile under `PILSNER_OFFLINE=1`. It drove the
packaged renderer's preload bridge and ran `pilsner --version` from Bash.
The execution log is `desktop-188-cli-install.log`.

This qualifies packaged Linux, Bash and a native CLI link. It does not
qualify a macOS or Windows install, a relocatable AppImage link, or shell
startup environment capture. The separate `desktop-188-ssh.log` exercises
the native CLI SSH transport through a synthetic SSH binary; it does not
establish the desktop SSH IPC contract.
