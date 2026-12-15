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
The normalized event does not poll account quotas, derive billing, or cover
other providers.
