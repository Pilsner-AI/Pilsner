# Pilsner desktop

Build the shared Rust engine addon and export the existing workspace renderer
from the repository root after installing the workspace dependencies:

```sh
npm --prefix apps/desktop run build:engine
npm --prefix apps/workspace run build:web
npm --prefix apps/desktop run build:package -- --dir
```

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

React Native's Hermes runtime does not expose Node-API. A future mobile bridge
can wrap `ClientEngine` in a small C ABI with bounded request and response buffers
and an owned engine handle. On iOS, ship a Rust static library with a Swift Expo
module; on Android, package a Rust library for each ABI and call it from a
Kotlin Expo module through JNI. Both can reuse the fixture with the same JSON
contract. No mobile binding or device build is included here.
