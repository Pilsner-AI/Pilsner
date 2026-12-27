# Packaged browser command scope and legacy skill import

Compared with the browser command schema in Paseo 0.21.3 at
`78ce8ef31e010c3aaa8045b946b644d2a57e6db1`. Pilsner shares five command
names with that 22-command schema. Its packaged surface is narrower:

| Command | Pilsner behavior |
| --- | --- |
| `list_tabs` | Inventory for the requested workspace on the local host |
| `snapshot` | The selected local guest; requires observation opt-in |
| `wait` | One text or URL condition, up to 512 bytes and five seconds; requires observation opt-in |
| `screenshot` | Viewport PNG, up to 4,194,304 pixels, 4,096 pixels per edge and 180 KiB; requires observation opt-in |
| `click` | One unmodified left click using the latest snapshot in the focused workspace; requires both opt-ins |

Pilsner refuses the 17 other commands: `new_tab`, `close_tab`,
`navigate`, `back`, `forward`, `reload`, `fill`, `type`, `keypress`,
`select`, `hover`, `drag`, `scroll`, `resize`, `logs`, `evaluate`,
and `upload`. It also refuses full-page screenshots and other click
variants. The packaged fixture sends the 17 commands and full-page capture
through the Rust broker and directly to the Desktop preload, which
forwards them to the main process. This comparison does not change the
protocol or advertise broader browser automation. See
[desktop-240](desktop-240.md) for the Electron beforeunload limitation.

For `DESKTOP-65B6284B5CEB`, the legacy desktop reader recognized
`paseo-loop` in a custom selection, but Pilsner renamed it to the
nonexistent `pilsner-loop` and rejected the entire import. The explicit
local owner import now drops `paseo-loop` as well as `paseo-plugin` and
continues to reject unknown names. This changes selection only; the
runner reads the disposable legacy profile and submits its selection to
the existing RPC. Desktop startup does not open or delete the legacy
selection file, and import does not install, update or remove skills.

The packaged Electron 44.12.2 smoke passed in default, observation, and
click modes using the desktop-240 package. The desktop-229 package
reproduced the import error. Workstation evidence is in
`/srv/meshify/.meshify-work/build/pilsner/evidence/desktop241/`:
`browser-default.log`, `browser-observe.log`, `browser-allowlist.log`,
and `legacy-before.log`.

Rebuilding the Rust CLI offline and replacing only
`resources/bin/pilsner` in the desktop-229 copy made the same fixture pass.
The explicit owner import mapped all five bundled names, omitted both
retired entries, installed nothing, and preserved the legacy profile and
retired skill file byte for byte. A password-authenticated request and an
unknown name were refused, and a repeated import left the saved selection
as it was. See `cli-build.log`, `legacy-after.log`, and `package.sha256`
in the same evidence directory. No package was published.
