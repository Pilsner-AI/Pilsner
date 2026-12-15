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

## Find in chat

The host still searches history. For 1,024 to 50,000 returned hits, the
workspace installs a Rust index to navigate the result list. The index keeps
page order, the estimated occurrence counts, and a source-sequence lookup
for each message role. A reveal can merge several source hits into one
displayed message. Updating that message's verified count or finding the
next hit takes logarithmic time; collapsing duplicates visits only the
matching hits. The model releases its index on clear, close, or error.
Small searches, unavailable engines, and rejected requests still work
through the local TypeScript implementation.

In the synthetic Node 22 benchmark, 200 reveals in a list of 20,000 hits took
32.33 ms in the old TypeScript loops, compared with 1.21 ms in Rust WASM
including bridge calls, plus 5.96 ms to build the index. These are medians
of seven alternating measured runs after two warmups. The measurements
include only local hit accounting and exclude daemon calls, scrolling,
and rendering. To run it, add `PILSNER_PROFILE_CHAT_FIND=1` to the Vitest
command above and filter tests with `-t 'pre-index Find loops'`.

## Chat outline

The transcript reports a reading position as the user scrolls. For outlines
with at least 1,024 prompts, the client installs the ordered source sequences
once when a new prompt index arrives. Rust returns the last prompt at or before
the reading position with a binary search. While the position stays within
that prompt's range, the UI reuses the answer without another bridge call.
Prompt text stays in the client. Changing the prompt index or closing the chat
releases the Rust model. Small outlines and unavailable engines use the
TypeScript lookup.

For 20,000 synthetic prompts and 2,000 reading positions, the previous
TypeScript scan took a median 18.39 ms. Rust WASM and bridge calls took
0.87 ms, plus 0.80 ms to install the index. Seven alternating measured runs
followed two warmups. This measures prompt lookup only, not repaint time.
To reproduce, run the unit project for
`src/agent-stream/chat-outline/rust-index.test.ts` with
`PILSNER_PROFILE_OUTLINE=1` and `PILSNER_TEST_WORKSPACE_WASM` pointing to the
built WASM asset.

## Reordered live frames

During an animation-frame batch, the live planner can recover adjacent
source rows that arrived in reverse order. It keeps duplicates stable and
orders at most 64 events within the epoch already certified by the cursor.
Rewinds, provider switches, unpositioned events and foreign epochs keep
their arrival ordering. The commit uses the progressed cursor even when
the last packet was a stale replay. Multibatch gaps still use canonical
catch-up; this planner does not retain event payloads across batches.
