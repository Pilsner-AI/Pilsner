# Draft checkpoint recovery

Unsent composer drafts live in the platform key-value store under the existing
`paseo-drafts` key. The host directory and conversation replicas can be removed
or rebuilt without clearing this key. Startup validates each saved draft
independently; a malformed draft entry cannot discard its siblings. This
recovers valid records in a readable JSON checkpoint. A completely unreadable
checkpoint cannot be reconstructed.

Draft text is normally checkpointed at most every 200 ms. Page-hide and
background notifications flush staged text before flushing the checkpoint.
A send or clear cancels staged text for that draft and queues an immediate
checkpoint after any earlier write. The checkpoint contains an empty
finalization record for that key. That record remains until a newer edit to
the same draft, so a delayed storage event cannot bring back older text.

On hydration and cross-window updates, the shared Rust engine compares
timestamps, then revision numbers, then whether the record is finalized.
Finalization wins an exact tie. Rust receives only these stamps; the platform
keeps draft text and attachments and performs the write. The same policy runs
locally if the Rust bridge is unavailable. These writes are ordered within a
client process. A process killed before the platform completes a pending
write can still lose that write, and concurrent windows do not share a
transaction.

The focused fixtures exercise checkpoint read/write, store hydration with a
malformed sibling, a delayed write followed by a clear, and stale peer replay.
Run the app's unit project for `src/stores/draft-store` after building the
WASM engine as described in [client-engine.md](client-engine.md). Set
`PILSNER_TEST_WORKSPACE_WASM` to the generated WASM path for the Rust parity
fixture.
