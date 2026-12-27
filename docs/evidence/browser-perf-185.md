# Browser measurement fixtures

These Chromium runs used the guarded Meshify launcher and the isolated Rust
daemon. Results are under the Pilsner build evidence directory. No external
provider was involved. These are focused regression checks; concurrent builds
were active and the host used the unoptimized development profile.

- `perf-browser-184.json`: the two terminal wire cases passed on the standard
  production export. The 50,000-line test measured 1.01 MB/s. Typing measured
  15.4 ms median and 52.7 ms p95. The latter does not satisfy the separate
  35 ms p95 release target. The burst instrumentation and cache write budget
  failed and are tracked separately.
- `search-browser-185.json`: the search check created all 50 intervening
  agents in order, within the host's concurrency limit. The warm results did
  not move when the deep archived result arrived on desktop and compact layouts.
- `profile-browser-185.json`: four cases passed against a separate web export
  built with `PASEO_WEB_PROFILING=1`. The standard React production build
  omits the required profiling hooks. The burst case measured 323 growth frames,
  5,908 characters and a 5.7 ms p95 React commit duration. After loading older
  history, p95 commit durations were 6.7, 4.1 and 3.1 ms. The Explorer drag did
  not rerender panes or mutate the shared stylesheet. Another workspace's
  agent updates did not rerender the open workspace.

The Rust fixture generates only the current tick's tokens. It matches the
frozen load provider's burst sizes and 90 ms gaps; the long model uses
50 ms ticks. The test stops the long turn after three six-second samples.
It does not measure a full 30-minute run. All six Rust daemon mock-stream
tests and strict provider Clippy passed in `stream-build-185.log`.

The subsequent `update-samples-186.json` run populated 20 background
workspaces with 20 agents each. Ten agents ran during each of three
20-second measurement windows. The browser observed updates during all
three. Median task time was 26.53 ms per incoming update, with 1.64 React
commits per update. This measures the current synthetic host traffic
(median 0.7 updates/second), not a vendor's token or usage cadence.
