# Pilsner desktop

After building the renderer, start it with `npm --prefix apps/workspace run serve:web`.
With an Electron binary installed for the workspace, run
`npm --prefix apps/desktop start`.

The launcher uses separate Pilsner app data, sandboxed web content, and the same
workspace and daemon login as the browser. It has no update feed. It only opens
a loopback renderer; `PILSNER_DESKTOP_RENDERER` overrides its loopback URL.

The pinned upstream desktop renderer bridge, terminal/browser helpers and
platform project remain in `apps/workspace/packages/desktop`. Its bundled Node
daemon lifecycle and installer are not used by this launcher; they need a Rust
daemon adapter before packaging the integrated desktop app.
