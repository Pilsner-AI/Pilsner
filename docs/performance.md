# Performance evidence

Use production builds and disposable profiles on the same hardware. Pin both
Paseo references in upstream.md and record the Pilsner revision, OS, CPU,
memory, build flags, data shape, warmup and sample count. Store raw results
outside Git under the build volume. Compare medians, p95 and p99, memory, CPU,
disk activity and main-thread utilization. Check output completeness before
interpreting latency. Use deterministic local streams to exclude model latency;
report authenticated vendor runs separately.

## Isolated projection measurements

In the b18972f fixture on this Linux development host, 40 warm search queries
over 5,000 synthetic workspaces took 136.50 ms in WASM versus 2,565.37 ms in the
inherited TypeScript path. Initial WASM indexing took 20.52 ms. Across 40
single-row status changes the incremental Rust response took 2.27 ms, full
WASM snapshots took 24.75 ms, and TypeScript took 17.13 ms. The sparse responses
totaled 3,174 bytes instead of 1,916,680. Matching outputs were asserted.
These are aggregate elapsed times for one fixture run, not p95 UI latencies.
The status and flat paths are gated at 5,000 rows, project grouping at 2,048.
The browser smoke checks that the production UI actually calls the engine.

For reproduction, build the web client, set PILSNER_TEST_WORKSPACE_WASM to
the absolute public/pilsner-engine.wasm path, and set
PILSNER_PROFILE_WORKSPACE_WASM=1 when running the app workspace's
src/runtime/workspace-engine.test.ts suite. The file index benchmark is
cargo bench -p pilsner-indexer --bench indexer. Neither proves full app targets.

## Release gates

Measure cold desktop startup (40% faster) and idle daemon memory (50% less)
against the frozen references. Test below 100 ms p95 cached switches, below
35 ms p95 terminal echo under load, 60 fps long-scroll and subsecond usable
cached reconnect. Required loads include empty, 5/20, 25/250 and 100/2,000
projects/agents; 100,000 history rows; 20 concurrent streams; ten terminals;
large dirty repositories and mixed binary/text diffs; repeated recovery;
1,000 managed hosts; and a 24-hour stability run. These remain release gates.
