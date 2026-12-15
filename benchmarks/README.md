# Linux host benchmark

For concurrent Pilsner PTY measurements, use an isolated build directory.
Build the CLI and its matching worker first, then the SDK example:

    cargo build --locked --release -p pilsner-cli -p pilsner-terminal-worker
    cargo build --locked --release -p pilsner-client --example terminal_load
    python3 -B benchmarks/terminal_load.py /path/to/release /path/to/new-report.json --samples 100

The launcher creates a fresh home and uses ten shell PTYs on one physical
connection. Each round rotates the first sender. The probe checks all bytes
in all ten replies, including per-slot sequence markers. Three warmups per
burst size are discarded. The report includes raw microseconds, binary
digests and nearest-rank quantiles. The measurement stops at SDK receipt;
it excludes rendering and does not qualify desktop keystroke latency.

Add `--stdio-fixture` to exercise the negotiated SSH terminal framing on
the same workload. The SDK launches a disposable executable that checks
the expected destination and runs the local `ssh-stdio` endpoint over
pipes. This includes the extra process and framing, without an OpenSSH
server, network round trip or remote machine. Reports identify the transport.

This measures local daemon readiness, authenticated reconnect, idle process-tree
memory, and PTY round trip. The benchmark uses the existing Pilsner release
binary and its matching `pilsner-terminal-worker`, and the published Paseo CLI
and server packages for these frozen releases:

| Paseo | Source commit reported by npm for both packages |
| --- | --- |
| 0.21.3 | `78ce8ef31e010c3aaa8045b946b644d2a57e6db1` |
| 0.20.1 | `ccec0727196aa4790a681349656ac01bdd51100e` |

The current package fixtures use the `patched-transport-3` dependency track.
They preserve the published Paseo and OpenCode SDK tarballs. The wrappers
update the HTTP, WebSocket, MCP, Markdown, identity and utility dependencies.
The runner checks actual resolution from the SDK and server, including
cross-spawn 7.1.2, Express 4 for Paseo, Express 5 for MCP and SemVer 7.8.6
for both server and protocol. For `patched-transport-2`, use the benchmark
directory at `0575683`. Each report
identifies the track, resolved transport and lock hash. To reproduce the
earlier `patched-spawn-1` smoke, use the benchmark directory at `1cd174a`.
Stage new directories when changing tracks; the runner rejects mismatched locks.

The nine-trial measurements in `comparison.json` use the original dependency
graphs. For exact historical reproduction, check out the benchmark directory
from commit `813112d62463421561eb3a7d7102b4871ffed905` in a separate
worktree and use its staging and run scripts together. The original lock
hashes are recorded in that report. Keep new measurements separate.

Run on Linux x86-64 with Node 22, npm, Rust, Python 3, and Bubblewrap with
unprivileged namespaces enabled. Stage disposable package trees in a new,
writable directory outside the checkout. This is the only step that downloads
packages; it uses the committed npm locks and disables lifecycle scripts.
Both locks include the prebuilt Linux x86-64 `node-pty` package.

```sh
bash benchmarks/stage.sh /path/to/new-fixtures
bash benchmarks/run.sh /path/to/release/pilsner \
  /path/to/new-fixtures/0.21.3 /path/to/new-fixtures/0.20.1 \
  9 /path/to/new-result.json
```

On the Meshify workstation use the dedicated launcher described in
[workstation storage](../docs/workstation.md) instead of calling run.sh
directly. The readiness limit defaults to 60 seconds per start. For diagnostics
only, set PILSNER_BENCH_READY_MS to 1,000 through 180,000 milliseconds. The
runner records the same limit for all products and includes the entire wait
in each latency. A later [contended run](../docs/performance.md#published-packages-under-disk-contention)
used the published packages and a post-TCP_NODELAY build.

The matching worker must be beside the Pilsner executable. The Pilsner
executables and npm locks are identified by SHA-256 in the output. The runner
mounts the staged package trees read-only in a fresh Bubblewrap PID and network
namespace. It mounts no developer home, exposes no host network interface, and
uses a small executable allowlist on PATH. Each daemon runs in the foreground
with a fresh home, generated local credential, and an ephemeral IPv4 loopback
port. Paseo relay, web UI, voice, dictation and optional plugins are disabled.
No provider session, desktop app, or remote service is used. The runner exits
on probe failure and emits raw results only if all trials pass. Product order
rotates; a multiple of three gives each product the same number of trials in
each position.

- **Cold readiness:** milliseconds from immediately before spawn to the first
  authenticated WebSocket server identity. The separately reported HTTP
  readiness checkpoint includes verified listener discovery, credential
  availability, and a successful health request.
- **Cached reconnect:** milliseconds from creating a new local WebSocket to
  receiving the same server identity, using the already-known endpoint,
  credential and client ID. Three measured reconnects follow one warm-up
  on each daemon. This measures the local protocol path, without discovery
  or UI rendering.
- **Idle memory:** one snapshot 350 ms after closing the first connection and
  before registering a workspace or starting a terminal. RSS and proportional
  set size (PSS) are summed across the verified daemon and its descendants.
  RSS can count shared pages multiple times; prefer PSS for comparisons.
- **PTY round trip:** milliseconds from sending an input frame to receiving
  the matching, freshly generated shell output through the subscribed
  WebSocket. Each trial uses `/bin/sh` and discards the first round trip.
  Workspace registration, PTY creation and subscription happen outside the
  timed section. Input echo cannot produce the full output marker.

These are single-host measurements on new processes and homes. The benchmark
does not drop the kernel file cache or pin CPU scheduling, and readiness
polling adds some detection time. A single idle sample does not represent
memory under load. Version-specific background processes remain part of the
measurements. The results do not establish remote, GUI, or provider performance.

The [reference run](comparison.json) used the existing release binary on an
Intel Core i5-14600K host running Ubuntu 26.04.1, with Node 22.23.3. The raw
JSON records all nine trials per product and all measured reconnect and PTY
samples. Medians, with observed minima and maxima in brackets:

| Measure | Pilsner | Paseo 0.21.3 | Paseo 0.20.1 |
| --- | ---: | ---: | ---: |
| HTTP readiness, ms | 102.2 [48.4, 1221.9] | 2263.9 [2018.8, 5313.3] | 2481.9 [2184.7, 3244.6] |
| Authenticated readiness, ms | 102.9 [49.8, 1226.7] | 2269.0 [2023.7, 5327.9] | 2484.7 [2189.4, 3247.7] |
| Cached reconnect, ms | 0.595 [0.270, 4.663] | 1.259 [0.743, 2.292] | 1.291 [0.765, 5.768] |
| Idle RSS, MiB | 11.4 [11.3, 11.7] | 633.4 [609.0, 634.9] | 844.5 [842.1, 846.3] |
| Idle PSS, MiB | 8.94 [8.77, 9.24] | 473.39 [449.15, 474.95] | 684.52 [682.21, 686.20] |
| PTY round trip, ms | 41.00 [0.34, 43.07] | 7.71 [6.86, 9.14] | 7.70 [4.48, 12.13] |

Pilsner used one process at the idle snapshot. Each Paseo release used five,
including the bundled compiler worker, even with optional plugins disabled.
The Pilsner PTY samples clustered below 1.1 ms and around 40-43 ms.

A follow-up compared four shell response sizes on the same local protocol
path. Each size had 32 measured round trips per variant with echo enabled
and another 32 with echo disabled. Padding is added before the output
marker; shell command length stays roughly constant.

| Median with shell echo, ms | 0 bytes | 64 bytes | 512 bytes | 4096 bytes |
| --- | ---: | ---: | ---: | ---: |
| Original release | 40.97 | 41.03 | 40.96 | 41.04 |
| Same release with TCP_NODELAY set on accept | 0.224 | 0.244 | 0.256 | 0.351 |
| Same source, debug build without the fix | 1.13 | 41.91 | 40.98 | 42.00 |
| Same source, debug build with the fix | 0.578 | 0.530 | 0.608 | 1.319 |

Without echo, the 4096-byte response still had a median above 41 ms in
both baselines. Neither variant with TCP_NODELAY produced a sample above
2 ms in this experiment. Setting TCP_NODELAY on accepted daemon sockets
prevents the Nagle delay when the PTY produces successive frames. The
release measurements in [comparison.json](comparison.json) predate the fix.
