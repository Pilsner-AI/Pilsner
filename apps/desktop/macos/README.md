# Pilsner for macOS

Choose a target from the same source checkout:

| Target | Package | Host |
| --- | --- | --- |
| `direct` | Developer ID signed `app.pilsner.desktop` DMG and ZIP | Bundles the Rust CLI, local daemon bridge, terminal worker, automation, and client addon |
| `direct-smoke` | Local ad hoc signed direct application | Same bundled host |
| `store-smoke` | Local ad hoc signed `app.pilsner.mobile` application using regular Electron | Connects to a separately installed host |
| `mas-dev` | Development signed App Sandbox application using Electron MAS | Connects to a separately installed host |
| `mas` | Signed installer for App Store Connect using Electron MAS | Connects to a separately installed host |

The Store app runs the existing browser workspace and Wasm engine entirely
from the bundle. Add a host through **Direct connection** or a supported
relay connection in the UI. The separate daemon runs agents and manages
projects. Use TLS or a trusted private network for direct connections away
from the same computer. The Store app does not start hosts, read their
credentials, install a CLI, expose a shell or filesystem bridge, or embed
remote websites as desktop browser panes. Host actions are still limited by
the permissions of the connected session. The renderer has no preload,
Node integration, or unsigned extension point. It opens HTTPS links in
the default browser.

## Recover after a graphics failure

If the Store client reports that its graphics process stopped, quit Pilsner
and reopen it. The next launch uses software rendering. Pilsner will not
restart itself or switch rendering modes in the middle of a session.

To try the normal graphics settings again, choose **Pilsner > Try Hardware
Acceleration on Next Launch**, then quit and reopen the app. This native
menu is available in software mode even if the workspace cannot draw. It
uses the Mac's preferred language. A failed retry can select software
rendering again on a later launch. The preference is an empty file in the
Store client's own profile, separate from the full desktop app.

## Build and check on a Mac

Use the repo's Rust and Node versions on a native macOS runner with Xcode 26
or newer for Icon Composer. The App Store distribution target builds one
universal Intel and Apple Silicon app. Direct and development targets use
the runner's architecture. Nothing is published by these commands.

```sh
npm --prefix apps/workspace ci
rustup target add wasm32-unknown-unknown --toolchain 1.100.1
node --test apps/desktop/macos/store.test.cjs
node apps/desktop/scripts/build-macos.cjs store-smoke

APP="$(find apps/desktop/release/store-smoke -type d -name Pilsner.app -print -quit)"
test -n "$APP"
node apps/desktop/macos/verify-store-bundle.cjs "$APP"
codesign --verify --deep --strict "$APP"
/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Contents/Info.plist"
CI=true node apps/desktop/macos/smoke-store.cjs "$APP" ./mac-evidence /absolute/path/to/pilsner
```

The smoke script expects a disposable Mac runner. Supply a matching CLI as
the last argument to create a private loopback host with providers disabled.
It connects with **Encrypt with TLS**, opens one workspace, quits, creates
another, then checks automatic reconnection over TLS and the exact second
workspace route. The fixture pins only the temporary loopback certificate's
public key in the smoke process; it does not install a certificate or change
system trust. Omitting the CLI checks only packaging, renderer isolation and
the connection form. The separate `smoke-store-tls.test.cjs` exercise tests
the proxy and Chromium pin without a Mac bundle. A store qualification also
needs the signed Store app and the real review endpoint's certificate.

For manual verification, start on a disposable Mac profile with no existing
host. Use a synthetic host to qualify a real connection:

```sh
cargo build --locked -p pilsner-cli -p pilsner-terminal-worker
fixture="$(mktemp -d)"
printf '%s\n' 'synthetic-mac-store-password' > "$fixture/password"
cat > "$fixture/config.json" <<JSON
{"listen":"127.0.0.1:0","passwordFile":"$fixture/password","providers":{"claude":{"disabled":true},"codex":{"disabled":true},"copilot":{"disabled":true},"omp":{"disabled":true},"opencode":{"disabled":true},"pi":{"disabled":true}}}
JSON
target/debug/pilsner --home "$fixture" daemon start
cat "$fixture/runtime/endpoint.json"
```

Choose **Direct connection**, enter the loopback address, port and fixture
password, and check that the host appears in the workspace. Quit and reopen
to verify reconnection. Then run
`target/debug/pilsner --home "$fixture" daemon stop`. The Store client must
not start a local daemon before or after that check. The `store-smoke`
bundle verifies packaging and the Chromium sandbox. Only a signed MAS
build can verify the Apple App Sandbox.

For direct distribution use `node apps/desktop/scripts/build-macos.cjs
direct` with a Developer ID Application identity and notarization
credentials configured through Electron Builder. The build checks the
notary configuration before compiling. Before creating the DMG and ZIP,
it verifies the signed app's stapled ticket and checks that users other
than the installer can read its resources and run its executables. Keep
the output directory private even when packaging a shareable app. Use `direct-smoke`
for a local package and give its startup a disposable `PILSNER_HOME`.

To opt in to the native Touch ID WebAuthn authenticator, set
`PILSNER_MAC_TOUCH_ID_PROFILE` to the Developer ID provisioning profile for
`app.pilsner.desktop` before building `direct`. The profile must authorize the
selected Developer ID Application certificate and its team-scoped WebAuthn
keychain group. The build grants that group only to the signed main
application. Verify the completed app with:

```sh
node apps/desktop/macos/verify-direct-bundle.cjs "$APP" --require-touch-id
```

The direct app enables the Electron API only after reading and verifying
its own Developer ID signature and entitlement. With no profile, direct
builds continue without Touch ID; ad hoc builds and MAS do not enable it.
Touch ID requires Apple silicon or a T2 Mac. Credentials are device-bound,
are isolated by Electron browser partition, and do not sync with iCloud
Keychain. The system browser remains an alternative for synced passkeys
and credential managers. Verify registration and assertion in a real
signed direct app on a disposable Mac profile with Touch ID hardware
before advertising the feature as qualified.

On that Mac, use an approved disposable local account with Touch ID
already enrolled. Start the fixture from the source checkout:

```sh
node apps/desktop/scripts/windows_passkey_fixture.mjs --disposable-mac
```

In the verified signed direct app, open **Browser**, choose the local
route, and open the printed localhost URL. Create a fixture passkey and
then sign in with it. Use the direct app's Touch ID prompt both times;
do not switch to a synced passkey, password manager, or external browser.
Record that Touch ID was offered and completed, plus the **Verified**
result inside the embedded tab and the terminal's assertion check.
The assertion alone does not identify which platform provider handled it.
Optionally cancel the first prompt, then retry in the same tab and partition.
Close the fixture and retire its disposable account after the test.

## App Sandbox and signing

In App Store Connect, open **Apps > Pilsner** and select **macOS** under
the existing iOS app. For initial setup, choose **Add Platform > macOS**.
Both Store clients use the same product name and bundle ID
(`app.pilsner.mobile`). Each platform has its own signed binary, provisioning
profile and review information. Use a Mac App Store Connect distribution
profile for that explicit App ID, never the iOS profile.

The direct Mac app still uses `app.pilsner.desktop`. Both Mac builds display
**Pilsner** and use separate local profiles and credentials.
Install signing identities in a temporary keychain and set
`PILSNER_MAC_PROVISIONING_PROFILE` to an absolute path outside Git. Set
`PILSNER_MAC_BUILD_NUMBER` to the reserved positive build number for an
upload when the default version-derived number is already used.

```sh
node apps/desktop/scripts/build-macos.cjs mas-dev
node apps/desktop/scripts/build-macos.cjs mas
```

The development build needs an Apple Development certificate and a
development provisioning profile for the target Mac. The distribution build
needs the Mac App Store application and installer identities and matching
distribution profile. Signer-managed team metadata and application group
come from those credentials. The checked-in app entitlements enable the
Apple App Sandbox and outbound connections. Helpers inherit the sandbox.

The installer runs as root. The Store packaging hooks check that all users
can read the payload and traverse directories, including after signing
embeds the distribution profile. The original profile stays private.
Run `lipo -archs "$APP/Contents/MacOS/Pilsner"` and check that the output
lists exactly `x86_64` and `arm64`, in either order. Run
`codesign --verify --deep --strict --all-architectures "$APP"` before
validating the signed installer.

Inspect both app and helper signatures with `codesign -d --entitlements :-
"$APP"` and validate the distribution installer with `pkgutil
--check-signature /path/to/Pilsner.pkg`. Use a signed development build to
repeat the host test before supplying the installer for review. App Review
will need a reachable test host and connection instructions; nothing in this
repository uploads a package or provisions review credentials.

Both builds compile the light, dark, and tinted artwork into the macOS
asset catalog. Electron Builder generates the legacy icon in the same step.

Before uploading a signed distribution installer, verify the actual
package on macOS with Xcode and Python 3.9 or later:

```sh
python3 -B scripts/macos_store_verify.py "$PKG" \
  --team "$APPLE_TEAM_ID" --version "$APP_VERSION" --build "$PILSNER_MAC_BUILD_NUMBER"
```

The verifier expands a private copy without installing it. It checks the
installer identity, installed modes, app metadata, both CPU architectures,
deep signature, profile and sandbox entitlements. Keep the reported SHA-256
with the upload receipt. Apple validation and installation through TestFlight
are separate steps.
