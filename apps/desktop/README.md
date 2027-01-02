# Pilsner desktop

## Connect to a host

In **Direct connection**, enter the host and port. For a public address,
keep **Encrypt with TLS** on. If Pilsner shows **Unencrypted**, check the
address and the host's TLS settings before sending a password. Changing
the host or port, or turning off TLS, clears the previous password.
Existing saved connections keep their settings.

## Find controls on a page

In the full desktop app, select a local **Browser** tab. Open **Page guide**
in the toolbar and choose **Show buttons**, **Show links** or **Show form
fields**. Numbered outlines mark up to 12 visible controls. Choose the
control yourself. The guide does not click or send page content to a model.

To reach a button or link with your keyboard, use the responsive browser
view. Select **Preview a choice**, pick its number, and check the blue
outline. Select **Move keyboard focus** to focus that control once. A site
can react to focus. You decide whether to activate the control. Fields and
private or obscured targets are unavailable for focus. If the page changes,
choose the category again to get fresh numbers.

Scroll to another part of the page and choose a category again to refresh
the marks. They clear when you interact with the page, switch tabs or wait
30 seconds. Press Escape inside the page to clear them, or choose **Stop
guide** to close the panel. The guide skips password and file inputs,
embedded frames and remote tabs.

To ask an agent about something you noticed, choose **Write a note** and
then **Open unsent draft**. Review the text in the new draft before you
send it. The guide adds only your note, without a screenshot or page text.
Cancel or leave the page to discard a note you haven't moved into a draft.

## Use a passkey on a website

In the full desktop app's **Browser**, use a local tab and open the site's
HTTPS address. The browser pane and a compatible authenticator must both
be available. Choose the site's passkey sign-in option. Check the site name
in the account chooser, then select your account and follow the
authenticator prompt. Cancel returns you to the site without choosing a
credential.

If your passkey is only available in another browser, choose **Open site
in system browser**. This opens the site's origin without copying a private
link, a sign-in token or the tab's session. Sign in again there. This is also the fallback when the native provider is unavailable.
[Touch ID](macos/README.md#build-and-check-on-a-mac) requires a signed direct
Mac build with the matching entitlement and Touch ID hardware. It does not
sync passkeys with iCloud Keychain. The Mac App Store client does not
include the desktop browser pane.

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
renderer. A Linux x86-64 package also requires `pilsner-debug-worker` next to
the bundled CLI, under `resources/bin`. The installed app's resources
include `legal/NOTICE` with the
Pilsner trademark attribution and the accompanying licenses under `legal/`.
A plain web export does not include the native browser pane. To build
the renderer on its own, run `npm --prefix apps/desktop run build:renderer`.
Build on the target OS and architecture.

On a loopback Linux x86-64 host with Bubblewrap, the owner can open a
`.elf` file in a trusted workspace and select **Debug static Linux
executable**. The sandbox stops at entry, steps one instruction and
continues to exit. It reports both instruction addresses, the outcome
and any console output. This supports static, single-threaded
executables; it does not attach to a running process or set breakpoints.
Set `PILSNER_CLANGD_EXECUTABLE` to an absolute clangd path in the
daemon's environment before starting the host to enable **Inspect symbol
at cursor** for saved C and C++ source. Each action uses only the
selected file, so clangd does not read project headers or build settings.

By default the packaged app starts or attaches to the loopback daemon in
`PILSNER_HOME` (normally `~/.pilsner`). Closing the desktop leaves it running.
Use `pilsner daemon stop` with the same home to stop it. Set
`PILSNER_DESKTOP_LOCAL=0` for a client-only window. The shell has no update
feed. The public Linux beta contains the host and browser workspace. The
Mac App Store client is in testing; a signed and notarized direct Mac
release and a qualified Windows installer are separate from that beta.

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
and JNI layers have host tests. The iOS and Android clients remain in
testing; the [mobile guide](../mobile/README.md) covers host connection
and local builds.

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

## Native Windows installer smoke

Run this check in an authorized, offline Windows x64 VM using a clean,
disposable interactive Windows account and x64 Node 26. Provide the standard
per-user NSIS Setup and independently recorded SHA-256 values for the
Setup, `resources/app.asar` and `resources/bin/pilsner.exe`. Keep the Setup filename unchanged.
Set `--scratch` to an existing local directory inside the guest and
`--evidence` to a new JSON file.

```powershell
node apps/desktop/scripts/windows_desktop_smoke.mjs --disposable-guest `
  --candidate 'D:\Artifacts\Pilsner Setup 0.2.0-beta.3.exe' `
  --candidate-version '0.2.0-beta.3' --candidate-sha256 '<setup SHA-256>' `
  --candidate-asar '<unpacked app.asar SHA-256>' --candidate-cli '<pilsner.exe SHA-256>' `
  --scratch 'D:\Smoke' `
  --evidence 'D:\Smoke\windows-desktop.json'
```

The runner installs silently to a new path containing spaces, checks the
uninstall entry and four bundled Rust executables, opens the actual installed
renderer, and tests its daemon status IPC and native Node-API projection.
It uninstalls and checks that the install directory and registration disappear
while fixture daemon data remains. The report records the fixture directory.

To check passkeys, use a disposable Windows account with a platform
authenticator. Add `--passkeys` to the native run. In the installed app,
open **Fixture Workspace > Browser**, choose the local route and enter the
printed localhost address. Choose **Create fixture passkey**, complete the
Windows prompt, then choose **Sign in with fixture passkey** and authenticate
again. Keep the tab open until the check finishes.

The test verifies the signed response and checks that **Verified** appears
inside the app. Record the Windows Hello prompt separately: an assertion
alone cannot identify the provider. Use only the disposable account and
revert the guest after the test. Uninstalling Pilsner does not erase a
passkey saved by Windows.

To exercise upgrade and rollback, also specify `--baseline`,
`--baseline-version`, `--baseline-sha256`, `--baseline-asar` and `--baseline-cli`
for a separate reviewed NSIS Setup using an older storage schema. The runner
installs the candidate over the baseline, checks the original workspace receipt
and host identity, then uninstalls it, reinstalls the baseline, and recovers
the automatic pre-migration backup into a fresh home. Revert the guest snapshot
after the run, including after failures.

Add `--verify-only` to check the Setup hash without running an installer.
With `--seven-zip /absolute/path/to/7z`, the same command also reads the
standard NSIS x64 payload and checks the embedded ASAR and CLI SHA-256
for each supplied Setup. It uses temporary space in `--scratch` (or the
system temporary directory) and leaves native checks marked as not run.
The native smoke does not verify Authenticode, the interactive setup
screens, or an automatic update feed.

## Enterprise setup

Pilsner works locally without activation. The full desktop distribution
includes the license and managed host helpers alongside its CLI in
`resources/bin`. The Mac App Store client connects to a separately running
host and does not include the local setup launcher.

On a device prepared by your administrator, choose **File > Enterprise
Setup...**. If prompted, choose the configuration JSON from your
administrator, review the organization, machine and management address,
and choose **Import Configuration**. Paste the separate one-use invitation
into the setup page and choose **Activate machine**. Closing the setup
window stops its loopback service. When Pilsner confirms the signed license
and policy allow workspace access, choose **Restart Pilsner** to use the
managed host. If the policy is pending, ask your administrator to install it.

The configuration and invitation serve different purposes. Pilsner checks
the configuration against verifier keys installed independently by your
administrator. It sends the invitation through the local setup page; it is
not a command-line argument. Keep the invitation private and do not forward
the local setup listener.

Each desktop profile keeps its managed host and workspace state separate
from its ordinary local home. A profile prepared for Enterprise uses the
managed deployment on restart. If setup is incomplete or the signed policy
no longer allows access at startup, the desktop offers **Open Enterprise Setup** and
does not start an ordinary host in its place. Administrators can find the
provisioning and recovery steps in the
[managed deployment guide](../../docs/enterprise-setup.md).
