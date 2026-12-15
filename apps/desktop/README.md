# Pilsner desktop

Build the shared Rust engine addon and export the existing workspace renderer
from the repository root after installing the workspace dependencies:

```sh
npm --prefix apps/workspace run build:desktop-main
npm --prefix apps/workspace run build:web
npm --prefix apps/desktop run build:package -- --dir
```

The workspace command checks the active main process, preload and IPC
bridge and builds the Rust engine. The older Electron sources under
`apps/workspace/packages/desktop` are a migration reference. They still
import the upstream Node daemon and are not the Pilsner entry point.

The package includes the renderer and a native addon built for the same OS and
architecture as Electron. The launcher serves the packaged renderer on a
loopback port and connects to a separately running Pilsner daemon through the
workspace's existing login. It has no update feed. Linux x64 was used for local
packaging verification; macOS and Windows builds have not been qualified.

For development, run `npm --prefix apps/workspace run serve:web` and
`npm --prefix apps/desktop start`. `PILSNER_DESKTOP_RENDERER` overrides the
renderer URL with another loopback HTTP endpoint. If Electron cannot load the
native addon, the same renderer uses the browser Wasm engine. If projection is
unavailable, the workspace continues to use its existing TypeScript and daemon
fallbacks.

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
