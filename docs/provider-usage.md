# Native provider usage

`ProviderEvent::usage()` reads the normalized `provider.usage` native event.
The raw provider events remain available. Consumers should count usage from
the normalized event only. Each sample replaces the previous snapshot for
its scope; successive samples are never added together.

Codex reports `last` and `total` independently. Use `last` for the pinned
app's input, cached input, and output counters; `last.totalTokens` is current
context usage. `modelContextWindow` is capacity. `total` contains the thread's
cumulative counters. Cache reads and reasoning output break out portions of
input and output; adding them again would double count.

Claude reports `total` for the finished run, with cost when provided. Cache
reads and cache writes are separate from uncached input. The latest native
usage iteration determines current context usage when available. Run totals
are never presented as current context, and missing fields remain absent.

Pi and Oh My Pi report session totals from `get_session_stats` and their last
assistant reply's usage when present. The adapter makes one bounded request
after a successful turn; an older CLI can still provide context via
`get_state`. Unsupported stats never turn a successful run into a failure.

OpenCode reports the latest completed CLI step's tokens as `last`. It does
not report cumulative token counts or model context capacity on this transport.
Identifiable steps contribute to the run's reported total cost once each.
The normalized event does not poll provider account quotas or derive billing.
