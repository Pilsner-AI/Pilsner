# Client timeline recovery

The workspace's live stream reducer asks the shared Rust client engine for
one plan per batch. It sends the current epoch and end sequence, whether the
client has an authoritative baseline, and the source position of each timeline
or rewind event. Rust decides whether to append, start coverage, reset to a new
epoch, drop a replay, or recover a gap. Before a baseline is installed, the
host still applies live events as an overlay.

An authoritative page can also carry rewind retirements. Rust sorts and merges
their half-open source ranges. The client visits each retained lane once,
retiring rows in that epoch by their original anchor. An updated row anchored
before a retirement, a row exactly at the exclusive end, and a local send with
no source position all survive.

The requests use the existing `process_workspace` JSON channel through browser
WASM, Electron Node-API, and the Expo native bridge. No message text, rendered
rows, or history windows cross the bridge for these operations. The host applies
the plan to existing objects, maintains paging and optimistic send state, and
performs any requested network catch-up. Older or unavailable engines and
rejected requests use the TypeScript fallback.

To reproduce with synthetic events, run `cargo test --locked -p pilsner-client-engine`
and build the browser engine with `node apps/workspace/scripts/build-engine.mjs`
from the checkout. From `apps/workspace/packages/app`, set
`PILSNER_TEST_WORKSPACE_WASM` to the absolute path of
`public/pilsner-engine.wasm` and run
`../../node_modules/.bin/vitest run --project unit src/runtime/workspace-engine.test.ts src/timeline/session-stream-reducers.test.ts`.
Use the workstation launcher and offline flag described in [workstation.md](workstation.md).
