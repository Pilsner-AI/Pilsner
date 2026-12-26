# Timeline browser verification

Worktree: `identity-153`, branch `local/timeline-155`. Offline isolated Rust Mock host, Chromium, no provider accounts or soak. Baseline and follow-up runs use the pinned `web-155-e38d4113` unless specified. See each named log and its matching results directory for assertions and traces.

| Full spec | Baseline pass/fail/skip | Fixture rerun pass/fail/skip | Passing evidence after follow-ups |
| --- | --- | --- | --- |
| agent-stream-closing-fence | 7/3/0 | 10/0/0 | 10/0/0 |
| agent-timeline-pagination | 9/2/0 | 10/1/0 | 11/0/0 |
| agent-timeline-resume | 3/3/0 | 4/2/0 | 6/0/0 |
| agent-timeline-sync-retry | 2/0/0 | 2/0/0 | 2/0/0 |
| chat-find | 6/4/1 | 6/4/1 | 10/0/1 |
| Total | 27/12/1 | 32/7/1 | 39/0/1 |

- `run.log`: 40-case initial baseline.
- `fence-run.log`: first 3-case fixture trial, 0 passed. Split chunks did not expose the first pause and two live reasoning assertions failed; the later suite passed all three with a settled timeline, paced chunks, and one reasoning delta.
- `final-run.log`: 40-case rerun after fixture changes.
- `find-run.log`: full Find rerun, 10 passed and 1 skipped. The skipped case needs directory timeline plugins, which Rust does not load.
- `cache-run.log`: 3 targeted reload and freshness cases passed against the fresh `cache-web` export. Both prior resume failures passed; the display-only fallback still passes.
- `item-run.log`: raw-window parity assertion passed, but the visible item group was initially labeled as other tools. `item-run-retry.log`: raw-window equality, all 50 distinct commands, the 15/50 legacy item group, and scroll anchor all passed after attaching a synthetic shell detail. The compatibility gate simulates 40 visible items; production Rust still counts raw records.
- `integrated-run.log`: final run of all five specs against `cache-web` and Rust build `ac3dd5d1`; 39 passed and 1 skipped in 2.4 minutes. Per-file counts match the final column above.

`mock-fixture-test.log`: 1 Rust fixture test passed. `find-native.log`: 20 client engine tests passed; `find-wasm.log`: offline Wasm build passed. `cache-unit-retry.log`: all 212 focused TypeScript tests passed.

Local commits in order: `99833e61` synthetic streams, `f2d9ec35` rendered Markdown Find, `08c1e9a3` cache coverage proof, `ac3dd5d1` legacy item-page fixture.
