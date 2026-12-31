# Pilsner desktop

## Connect to a host

In **Direct connection**, enter the host and port. For a public address,
keep **Encrypt with TLS** on. If Pilsner shows **Unencrypted**, check the
address and the host's TLS settings before sending a password. Changing
the host or port, or turning off TLS, clears the previous password.
Existing saved connections keep their settings.

## Use a passkey on a website

In the desktop **Browser**, use a local tab and open the site's HTTPS
address. Choose the site's passkey sign-in option. Check the site name
in the account chooser, then select your account and follow the
authenticator prompt. Cancel returns you to the site without choosing a
credential.

If your passkey is only available in another browser, choose **Open site
in system browser**. This opens the site's origin without copying a private
link, a sign-in token or the tab's session. Sign in again there. The
desktop browser pane is separate from the web and mobile clients.

## Build from source

Build the shared Rust engine addon and export the existing workspace renderer
from the repository root after installing the workspace dependencies:

```sh
npm --prefix apps/workspace run build:desktop-main
npm --prefix apps/desktop run build:package -- --dir
```

The workspace command checks the active main process, preload and IPC
bridge and builds the Rust engine. The older Electron sources under
`apps/workspace/packages/desktop` are a migration reference. They still
import the upstream Node daemon and are not the Pilsner entry point.

The package builds the renderer with the Electron overlay, then stages the Rust
CLI, terminal worker, MCP and automation binaries next to the native addon and
renderer. The installed app's resources include `legal/NOTICE` with the
Pilsner trademark attribution and the accompanying licenses under `legal/`.
A plain web export does not include the native browser pane. To build
the renderer on its own, run `npm --prefix apps/desktop run build:renderer`.
Build on the target OS and architecture.
By default the packaged app starts or attaches to the loopback daemon in
`PILSNER_HOME` (normally `~/.pilsner`). Closing the desktop leaves it running.
Use `pilsner daemon stop` with the same home to stop it. Set
`PILSNER_DESKTOP_LOCAL=0` for a client-only window. The shell has no update
feed. Native macOS and Windows builds have not been qualified.

The bundled renderer requests a new one-use ticket for each connection.
Its stable `pilsner-app://workspace/` origin preserves browser storage across
restarts. An explicit home uses its own desktop profile. Launching another
copy for the same profile sends its target to the existing process.
Use `pilsner agent open ID_OR_PREFIX`, `pilsner workspace open ID_OR_PATH`
or `pilsner project open ID_OR_PATH` to open a registered target.

The desktop helper verifies the local owner, endpoint and running daemon.
If an existing daemon predates ticket support, update and restart it first.
If the running daemon restarts on a different loopback port, Desktop verifies
the original identity and reconnects. Stopping the daemon explicitly leaves it
stopped; start it again with `pilsner daemon start` or reopen the desktop.
See [host contracts](../../docs/protocol.md) for ticket and policy checks.

For development, run `npm --prefix apps/workspace run serve:web` and
`npm --prefix apps/desktop start`. `PILSNER_DESKTOP_RENDERER` overrides the
renderer URL with another loopback HTTP endpoint. That mode never enables
the host bridge. To try automatic startup from source, unset the override
and set `PILSNER_DESKTOP_CLI` to an absolute CLI path and `PILSNER_HOME` to
a fresh absolute directory. Development binds a dynamic port on 127.0.0.1.
If Electron cannot load the
native addon, the same renderer uses the browser Wasm engine. If projection is
unavailable, the workspace continues to use its existing TypeScript and daemon
fallbacks.

Packaged Desktop starts its adjacent Rust CLI directly. The daemon status
diagnostic uses the same executable and local home as the desktop bridge.
This package does not run JavaScript entrypoints through Electron-as-Node,
import a Paseo skill selection file, or install the upstream development-only
React DevTools extension. The display-sleep compositor watchdog is macOS-only.

Verify that Node-API and Wasm agree on the same fixture:

```sh
node apps/desktop/scripts/test-engine.cjs \
  apps/desktop/resources/pilsner-client-engine.node \
  apps/workspace/packages/app/public/pilsner-engine.wasm
```

The [Expo mobile app](../mobile/README.md) uses the same Rust client engine
through a C interface, with JNI on Android and a Swift module on iOS. The C
and JNI layers have host tests; mobile builds and devices have not been
qualified.

With the engine and web export built, run the Linux launch check from
the repository root in a disposable profile:

    xvfb-run -a node apps/workspace/scripts/smoke-desktop.mjs

Set `PILSNER_ELECTRON_PATH` to an existing Electron executable when
installation scripts are disabled. The check loads the renderer on a
temporary loopback port and exercises native projections before and after
reload. It does not start a daemon or use provider accounts.

Run the host journey with a disposable profile and a synthetic provider:

    xvfb-run -a node apps/workspace/scripts/smoke-desktop-host.mjs /absolute/path/to/pilsner

Set `PILSNER_TEST_DESKTOP` to the packaged executable to test its bundled
host. The check creates workspaces through the CLI before and after reload,
closes the app, reopens it against the same process and verifies new live
updates. It checks unsent draft recovery, isolation between profiles and,
when packaged, dispatch from the adjacent Rust CLI. It stops the fixture
daemon on exit.
