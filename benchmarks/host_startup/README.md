This Linux benchmark pairs two foreground starts of each product. The first starts
with a new private application home; the second restarts the same home after
shutdown and checks that the server identity survives. Both measure elapsed time
from immediately before spawn until an authenticated WebSocket server identity.
The same generated password login is used for all three products. The start
includes application bootstrap and the authentication handshake. Readiness uses
the Rust endpoint file or Paseo's worker IPC announcement, checked against the
authenticated identity. The harness reports per-process and total RSS and PSS
from Linux smaps_rollup after a 350 ms idle interval, raw samples, and median,
p95 and p99 for each phase and product. Product order rotates across pairs.

Use Linux, Node 22, the optimized Pilsner binary and its exact source revision,
and the two already staged frozen source trees from
[the compatibility fixture](../../docs/frozen-host.md), including their cached
dependencies. The source worker entry points run under Node and tsx; the probe
does not use the package CLI as a supervisor. No provider commands are on PATH,
and relay, agent MCP, web UI, voice and dictation are disabled. Bundled bootstrap
processes remain part of the measurement. No dependency installation is needed.

On Meshify, run from the checkout and place the output on the mounted evidence
directory. Substitute your actual release executable, frozen source stage and
source commit. Choose a new output path:

```sh
PILSNER_OFFLINE=1 /srv/meshify/.meshify-work/projects/pilsner/scripts/meshify-run startup \
  node benchmarks/host_startup/run.mjs "$release_binary" "$frozen_source_stage" \
  "$release_commit" 30 /srv/meshify/.meshify-work/build/pilsner/evidence/host-startup.json
```

The launcher must provide a loopback-only namespace and volume-backed temporary
directory. It runs each trial serially; avoid concurrent builds or heavy I/O
for the measurement. The OS page cache is not flushed. The startup numbers
are for empty and reused application homes, not disk-cache temperature.
They include the cost of running TypeScript through tsx for the frozen source
workers and must not be presented as measurements of the published binary
packages. Use the [package benchmark](../README.md) for that comparison. The
memory sample sums foreground daemon session members, which includes normal
children but would omit a helper that migrates to a new OS session. RSS may
count shared pages repeatedly; PSS apportions them. Both values describe one
idle instant. Percentiles use nearest rank; with fewer than 100 trials p99
is often just the maximum, and a one-pair smoke is for fixture qualification
only. The Rust executable hash is recorded separately from the caller-supplied
source revision; pass the commit used for the binary, not the benchmark commit.
Completed pairs are appended to `OUTPUT.samples.jsonl` immediately. A failed pair
stops the run and writes `OUTPUT.failures.jsonl` with the failed phase, the
startup and teardown errors, and the redacted end of the daemon log. Startup
and graceful teardown have separate 60-second and 10-second deadlines. Forced
teardown rejects the pair. The summary JSON is written only when every planned
pair succeeds. No evidence files belong in Git.
