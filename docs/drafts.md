# Draft checkpoint recovery

Unsent composer drafts live in the platform key-value store under the existing
`paseo-drafts` key, with a second copy at `paseo-drafts-recovery`. The host
directory and conversation replicas can be rebuilt without clearing either.
Startup reads both independently. One unreadable checkpoint does not block
recovery from the other. A malformed record does not discard its siblings,
and a readable finalization stamp still suppresses old text when its payload
is damaged. Legacy records can fill gaps without replacing current records.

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
locally if the Rust bridge is unavailable.

An ordered write joins valid durable records with the pending checkpoint,
writes the recovery key first, and then updates the existing primary key.
If the first write fails, the primary is left alone. If the second fails,
the next load sees the recovery copy before choosing records. Browsers use
Web Locks where available to coordinate this read and write across tabs.
Other clients keep the existing per-process ordering; older builds and
uncoordinated windows are not part of the same transaction.

If either readable envelope uses a newer format, the client reports that
condition without loading the older copy or writing to either key. Pending
edits remain in memory. Whole-store clear writes empty finalization records
before touching the primary, so interruption between writes cannot revive
older text while the recovery copy is available.

An edit or clear can still be lost if it stops before the first write
completes. Both copies can fail in the same storage failure. For example,
if the primary write after a clear failed and the recovery copy later
becomes unreadable, the remaining older primary cannot prove the clear.

The focused fixtures exercise unreadable and partially damaged checkpoints,
interrupted writes, legacy siblings, stale peers and finalization stamps.
Run the app's unit project for `src/stores/draft-store` after building the
WASM engine as described in [client-engine.md](client-engine.md). Set
`PILSNER_TEST_WORKSPACE_WASM` to the generated WASM path for the Rust parity
fixture.
