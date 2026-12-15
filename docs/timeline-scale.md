# Canonical timeline scale fixture

The fixture seeds 100,000 synthetic timeline records in a temporary SQLite
database initialized by the Rust daemon. Four rewind records each retire 20
source rows. It walks backward through 500 canonical pages over a loopback
WebSocket, sends each page to the production Chromium projection worker and
release WASM, and assembles those pages with the app reducer. The reducer's
Rust workspace requests use the real WASM bridge. No provider starts.

The test checks each source position once, all four retirements, and the final
ordered sequence of all 99,916 visible source tokens. It also asks the daemon
for a stale-epoch reset and checks that a reversed pair of new live fragments
advances the app cursor without accepting a replay.

Observed on the Meshify workstation with Node 22 and local headless Chrome.
Times are milliseconds over 500 pages of up to 200 records per run.

| Stage | Previous p50 / p95 / p99 | Updated p50 / p95 / p99 |
| --- | ---: | ---: |
| Canonical request and parse | 11.27 / 28.77 / 50.05 | 7.87 / 27.12 / 32.51 |
| Chromium worker round trip | 2.60 / 6.60 / 9.10 | 2.10 / 5.50 / 7.40 |
| App reducer | 14.35 / 58.78 / 73.47 | 2.76 / 15.74 / 22.71 |

The reducer used to scan and copy the complete retained tail for every
unmatched prompt on an older page. It now gathers possible prompt identities
once and keeps the existing match policy for candidates that could overlap.
Only the reducer changed; the request and worker times show run-to-run
variation under shared workstation load. The fixture deliberately retains the
entire projected history to exercise the reducer. It doesn't measure
rendering, scrolling frame rate, remote network latency, or native devices.

Build the WASM with `node apps/workspace/scripts/build-engine.mjs` from the
checkout. In `apps/workspace/packages/app`, set `PILSNER_SCALE_BIN` to the
absolute path of a built Rust daemon/CLI containing timeline retirement
support, then run:

```sh
../../node_modules/.bin/vitest run --project unit src/timeline/timeline-scale.test.ts
```

Use the absolute launcher and loopback-only setting in [workstation.md](workstation.md).
