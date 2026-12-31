# Performance evidence

Use production builds and disposable profiles on the same hardware. Pin both
Paseo references in upstream.md and record the Pilsner revision, OS, CPU,
memory, build flags, data shape, warmup and sample count. Store raw results
outside Git under the build volume. Compare medians, p95 and p99, memory, CPU,
disk activity and main-thread utilization. Check output completeness before
interpreting latency. Use deterministic local streams to exclude model latency;
report authenticated vendor runs separately.

## Terminal response under load

`terminal-keystroke-stress.spec.ts` checks all 600 echoed bytes with
zero delay by default. Set `PILSNER_TERMINAL_KEY_DELAY_MS=12` to pace
the browser keyboard while leaving the daemon-only burst unchanged.
Both modes passed (`terminal-stress-release-221b.log` and
`terminal-paced-release-222.log`). Input and output spans, plus the
signed offset of the first output from the final input, distinguish
interleaved echo from a backlog. The separate Node injection has no
browser keydown or input match; its output must still match exactly.

On the 191020ff release host with 20 concurrent synthetic streams,
`terminal-raw-225.json` measured 6.18 ms p95 and
`terminal-browser-225.json` measured 52.8 ms p95 to DOM and 86.4 ms to
the next animation callback. Neither DOM mutation nor the callback
establishes visible pixels. The 35 ms visible-output target is still open.

The Xvfb marker probe now supports Chromium and the packaged desktop.
Two 150-key loaded Chromium comparisons retained every numbered reply
and 20 concurrent streams. A dirty-row flush reduced DOM p95 from
33.1 to 17.3 ms, but pixel p95 changed from 73.48 to 74.53 ms. In
reverse order the baseline and prototype measured 72.47 and 57.39 ms.
The renderer change was rejected. See `terminal-browser-226-pixel-*.json`.

## Long streamed code blocks

The unit benchmark in `streaming-rust.test.ts` runs the same 26 incremental
inputs with the TypeScript parser and the release Rust WebAssembly engine.
Set `PILSNER_TEST_WORKSPACE_WASM` to the absolute built module and
`PILSNER_PROFILE_MARKDOWN_FENCE=1` when running the app unit suite.
Alternate order, warm up twice and take the median of the next five runs.
Every frame must have exactly the same head parts and tail. On the final
24,771 UTF-16 unit input, the total full-parser work across all frames
fell from 602,696 to 46,268 units. Local medians were 81.68 vs 6.75 ms
before the stricter bridge checks and 147.86 vs 12.10 ms on the repeat
with those checks. See md-wasm-73-{01,02}.log. The runs were not isolated
from concurrent builds. CI asserts output and work bounds, not timings.
This measures the splitter alone; the render and scrolling targets are open.

## Concurrent agent recovery

The isolated 17632821 comparison used one release binary, SQLite NORMAL,
20 workers and unchanged 25-second deadlines. The experimental path delegated
checkpoints to the background worker, retained a 128 MiB WAL and restored
automatic checkpointing on a stall, worker exit or size threshold. The first
candidate run confirmed activation without fallback. All four runs timed out:

| Evidence (wal-134-*.jsonl) | Elapsed seconds | Confirmed | Additional provider records | Pending queue at stop |
| --- | ---: | ---: | --- | ---: |
| rehearsal-01, candidate | 76.444 | 520 | 16 outstanding | 16 |
| control-01, default | 80.086 | 364 | 9 completed, 3 outstanding | 11 |
| default-02 | 130.839 | 977 | 18 completed | 0 |
| worker-02, candidate | 221.482 | 866 | 20 outstanding | 20 |

All four stopped databases passed quick and full integrity checks. Every
confirmed turn had a provider record and durable completion. No duplicate
provider records or duplicate timeline starts were found. Four more
admissions in the first candidate run ended in failure without a provider
record; eight in the first control were pending before provider dispatch.
The first control recorded a 32.550 s nonterminal commit overlapping a
36.048 s PASSIVE checkpoint. Their overlap does not establish causation.
The second candidate failed to stop cleanly, so its checkpoint histogram
was unavailable. This change did not qualify for integration. See also
the aligned checkpoint and transaction diagnostics in 310e29e4.

The dba46778 release with the standard checkpoint schedule completed the
180-second, 20-worker mixed rehearsal with 3,086 turns, 767 same-epoch
replays, 40 restart replays, two restarts and clean integrity. The three
epochs recorded 33, 61 and 41 slow admissions; the longest measured
admission commit was 2.030 seconds. See host-126-rehearsal-01.jsonl.
The seventh 24-hour attempt started 2026-12-21 at 15:11 UTC with SHA-256
5bebbba0583cea251f9abfa1d72b75cef00fcc511f886848f597e45db303d539.
It failed on all 20 workers before the first restart at 2,151.837 seconds.
It completed 34,360 turns and 8,581 same-epoch replays. The stopped
provider ledgers contained all confirmations plus 13 more records; this
run did not establish their per-turn database outcomes. The queue was
empty, all 20 agents were idle and the full SQLite integrity check passed.
The quick check exceeded its budget. See host-126-24h-01.jsonl.

The slowest observed nonterminal write took 73 microseconds in SQL and
22.464 seconds in commit. The longest recorded admission commit took
4.196 seconds; writer queue delay reached 23.865 seconds. The slowest
completed PASSIVE checkpoint took 32.112 seconds; the maximum successful
foreground trim was 18.999 ms. Checkpoint maxima alone cannot show
overlap with the timed commit. Keep the 25-second deadlines, SQLite
durability and three planned restarts for future 86,400-active-second runs.

The sixth long-run attempt used the experimental checkpoint worker on
the exact binary from the paired runs below. At 8,884.604 seconds the first
25-second deadline elapsed. All ten CLI and ten direct workers timed out
on turns before the first planned restart. The ledger scan found all
146,181 confirmed turns, no extras, and 36,540 successful same-epoch
replays. Seven prompts were pending at shutdown; neither stopped-state
integrity check finished within its budget. This is a failure, not
24-hour qualification. See host-101-24h-01.jsonl.

The longest recorded database job was prompt admission at prompts.rs:283
(26.921 seconds), followed by another admission taking 11.061 seconds.
Maximum writer queue delay reached 38.622 seconds. The slowest PASSIVE
checkpoint took 47.296 seconds and the slowest successful trim took
20.654 seconds. Aggregate checkpoint maxima do not identify which
operation delayed admission. This binary measured SQL versus commit
only for provider turn writes, not for the prompt transaction.

The b9c2f964 release passed the 180-second rehearsal with 3,380 turns,
834 same-epoch replays, 40 post-restart replays, two restarts and clean
integrity. The largest split commit measurement reached 8.634 seconds.
The fifth 24-hour attempt used the same binary with 25-second deadlines.
See host-97-24h-01.jsonl. Its release digest is
9db8adf242c368fc7bad382dc49b8e972c61098a67065060d907cda508e998f8.

At 1,790.742 seconds the first timeout occurred. Ten CLI and nine direct
requests timed out before the first planned restart. All 32,528 confirmed
turns were in the twenty contiguous provider ledgers, plus 19 unconfirmed
dispatches. There were 8,121 same-epoch replays, no unresolved queue rows,
and both stopped-state integrity checks passed. Two consecutive slow
terminal writes spent 13,378,602 and 5,230,611 microseconds in commit,
270 and 287 in SQL, and 109 and 99 after commit. Maximum writer queue
delay reached 23.726 seconds. These measurements locate the delay but do
not identify which work inside SQLite commit was responsible. The
24-hour, restart, latency and full-delivery gates remain open.

The release at eea203a5 passed a 180-second mixed rehearsal with 20 workers,
2,426 turns, 598 same-epoch replays and 40 restart replays across two restarts
(host-92-rehearsal-01.jsonl). The 86,400-second qualification uses this same
binary, SHA-256 09327530e74a8531aec650fed60b3aa0ed3b3b1b82aaefa15fef782a994a1b35,
a 900 ms pause, a replay every fourth turn, three planned restarts and the
unchanged 25-second deadlines. The fourth attempt failed before the first
restart. At 1,493.48 seconds ten CLI and ten direct requests timed out. A
single writer job from execution.rs:661 took 27.281 s after 125 microseconds
of queueing. The next calls waited up to 26.548 s. This locates the stall
inside the turn-recording job but does not prove which statement or system
call was responsible. After shutdown, all 24,140 confirmed turns appeared in
contiguous ledgers, plus one additional dispatch. Nineteen pending prompts
remained. The bounded integrity check exhausted its budget. Neither recovery
nor 24-hour stability is verified. See host-92-24h-01.jsonl.

In the two-epoch synthetic burst, 768 exact text and reasoning events
produced 405 + 403 writer jobs before batching and 45 + 43 after. This
counts all writer jobs in each epoch, not just provider events. The Rust
consumer drains only deltas already available, preserving per-event rows,
native boundaries and live order. See stream-burst-92-baseline-03.log,
stream-batch-integrated-92-01.log and host-92-rehearsal-01.log. These job
counts do not measure the elapsed time of general workloads.

The third 24-hour attempt (a24a943, host-72-24h-01.jsonl) timed out before
the first restart after 175,764 completed turns and 43,934 same-epoch replays.
At 10,393 seconds, one direct client waiting for acceptance timed out; nine
others were waiting for settlement. Ten CLI subprocesses also timed out.
Final delivery and integrity are unknown. The shutdown histograms show a
16.248 s maximum writer queue delay, 16.345 s maximum writer operation,
20.279 s maximum successful PASSIVE checkpoint and 199 ms maximum successful
foreground trim. These independent maxima cannot be added or attributed
to one request. Median and tail throughput cannot substitute for recovery.

The first 24-hour attempt on December 21 failed before a planned restart.
All 20 workers failed after 41,446 completed turns and 10,353 replays;
the final exception was TimeoutExpired after 2,890.816 s including shutdown.
No completed turn was observed between the last two samples. Neither the
cause nor final SQLite integrity was established. See host-63-24h-01.jsonl.
Harness 03d5ec2 now retains bounded phase counts, scheduler state and
clean-stop checkpoint timings on failure. An offline two-worker rehearsal
verified 356 turns and one restart. Injected CLI replay and direct-wait
timeouts were attributed to the right phases, without logging the injected
values. See host-soak-diagnostics-{pass-67-02,fail-67-01,direct-fail-67-01}.jsonl.
A new run uses the same release 5af5ee4, 20 mixed workers, 900 ms pause,
every fourth turn replayed, three restarts and 15-second sampling. Check
host-67-24h-01.jsonl for a final pass before accepting the gate.

The December 21 rehearsal used release CLI 7cacdb4 with the host soak
harness from 196813f. Twenty synthetic agents ran for 180 active seconds,
with two graceful restarts, a 900 ms pause and a replay every fourth turn.
All 2,093 provider turns were unique and ordered. The harness authenticated
2,133 connections, checked 519 same-epoch and 40 post-restart receipts,
and finished with zero errors and a clean SQLite integrity check.

The 42 daemon samples ranged from 29,208 to 39,916 KiB RSS and 14 to 39
file descriptors. These exclude CLI and provider processes. The p95
histogram upper bounds were 2 ms for ping, 8 ms for reconnect and 5,000 ms
for a turn. The longest turn took 9,950 ms and a same-epoch replay took
9,874 ms. Both include a new CLI process. Investigate the delay with
isolated runs before attributing it to the provider, database or host.
This rehearsal does not establish 24-hour stability or rendered latency.
Evidence: host-soak-49-release-20-01.jsonl. See the
[workload instructions](../benchmarks/README.md).

The ten-minute repeat at b0549a0 used the same pacing, 20 workers and two
restarts. It verified 7,746 ordered turns, 7,786 authenticated connections,
1,928 in-epoch replays and 40 after a restart. SQLite integrity passed.
The 127 daemon samples showed 28,972 to 39,748 KiB RSS and 14 to 110
file descriptors. Ping p95 was at most 1 ms and reconnect at most 4 ms.
Turn p95 was still at most 5,000 ms and the maximum was 19,629 ms. A
same-epoch replay reached 18,144 ms. These results include concurrent
build activity (host-stability-51-ten-minute-01.jsonl).

A 135-second mixed run used ten CLI workers and ten direct WebSocket
workers. All 2,113 turns, 523 same-epoch replays and 20 post-restart replays
passed. The slowest CLI and direct turns both spent about 4.4 seconds
between the provider's completion emission and client receipt. Provider
execution stayed below 32 ms (host-latency-52-mixed-20-01.jsonl).
A separate 90-second diagnostic completed 1,226 turns. The serial database
worker queued a 0.5 ms operation for 1.95 seconds; one provider event
occupied it for 1.71 seconds. File syncs reached 3.04 seconds across the
process tree. These traces do not identify an individual SQLite syscall
with a particular operation (host-dispatch-53-trace-01.jsonl and
host-dispatch-53-soak-01.jsonl). Keep normal durability during comparisons.

## Checkpoint scheduling and retained log space

The frame-aware experiment measured outstanding frames with SQLite NOOP,
coalesced notifications, requested PASSIVE at 750 frames or a dirty age of
500 ms, and restored the saved automatic checkpoint threshold on worker
failure or a two-second stall. The synchronous level and 16 MiB physical
WAL trim trigger stayed unchanged. Four sequential release runs used
the same binary (5a810927, SHA-256
7e3c951160e01dad54868968c5da3b076f648e32820f3cfb4f32521315c19f03) with
harness 09b7c8d0. Each ran 540 active seconds, 20 mixed workers, one
restart, replay every fourth turn, 900 ms pauses and three-second sampling.
Both epochs confirmed the requested mode. All passed exact delivery,
20 restart replays and SQLite integrity.

| Run, in order | Turns | Same-epoch replays | Max turn ms | Max writer queue ms | Peak sampled WAL bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Default 01 | 9,574 | 2,386 | 5,938 | 5,356 | 27,249,712 |
| Background 01 | 10,316 | 2,573 | 3,891 | 3,831 | 26,380,392 |
| Background 02 | 9,684 | 2,414 | 7,207 | 7,042 | 40,944,592 |
| Default 02 | 7,710 | 1,918 | 14,792 | 14,686 | 104,087,712 |

The experimental worker completed more turns in both pairs. The host
was shared, and the last baseline's PASSIVE operation reached 20.844 s.
These four runs do not establish a stable percentage improvement. The
second candidate also had a 6.981 s foreground trim. See
wal-101-{default,background}-{01,02}.jsonl and wal-comparison-101-{01,02}.log.

The 30-minute release run at aa50fda completed 30,170 ordered turns,
30,210 reconnects, 7,536 same-epoch replays and 40 post-restart replays.
Both restarts and SQLite integrity passed with no errors. Turn p95 and
p99 histogram upper bounds were 1,000 and 5,000 ms. The largest sampled
WAL was 193,413,432 bytes despite the background PASSIVE checkpoint
worker (wal-checkpoint-55-30min-01.jsonl).

Two sequential 540-second runs compared that strategy against an 8 MiB
retained-log setting and rate-limited TRUNCATE attempts above 16 MiB.
Both used 20 synthetic workers, half CLI and half direct WebSocket, a
900 ms pause, one restart and replay every fourth turn. Both finished
with zero errors, exact dispatch and clean SQLite integrity.

| Metric | Baseline 56e1e08 | Candidate a616ff6 |
| --- | ---: | ---: |
| Exact turns | 10,553 | 9,652 |
| Same-epoch / post-restart replays | 2,628 / 20 | 2,405 / 20 |
| Largest sampled WAL, bytes | 24,621,152 | 16,039,192 |
| Last sampled WAL, bytes | 24,621,152 | 8,388,608 |
| Peak sampled RSS, KiB | 41,160 | 41,468 |
| Turn p50 / p95 / p99, ms upper bounds | 64 / 512 / 2,000 | 128 / 1,000 / 5,000 |
| Maximum turn, ms | 2,528 | 5,332 |

The smaller peak came with 8.5% fewer completed turns in this pair.
This is not proof that a particular checkpoint caused the slower turns:
a two-second sample can miss a high-water crossing and the runs were
sequential. Measure trim attempts and writer queue delay before calling
this an improvement. A long-lived reader can delay reclamation; the
settings are not hard file-size limits. The 24-hour gate remains open.
Evidence: wal-bound-56-{baseline,candidate}-09min-01.jsonl and
wal-bound-56-supervision.log.

A second pair ran the same 540-second workload with fixed-size writer
queue and checkpoint histograms. Both passed exact delivery, one restart,
twenty restart replays and SQLite integrity. Times below are milliseconds;
percentiles are histogram upper bounds. Neither run attempted a foreground
trim, so these results do not attribute the difference to trimming.

| Metric | Current policy 6fa6eb7 | SQLite reuse only a84493c |
| --- | ---: | ---: |
| Exact turns / same-epoch replays | 10,660 / 2,659 | 9,868 / 2,458 |
| Peak sampled WAL, bytes | 10,551,352 | 91,492,872 |
| Final sampled WAL, bytes | 8,388,608 | 8,388,608 |
| PASSIVE complete / incomplete / busy | 1,308 / 5 / 0 | 1,034 / 6 / 2 |
| Longest completed PASSIVE | 2,210 | 5,250 |
| Writer queue p95 / p99 / max | 4 / 64 / 3,149 | 4 / 256 / 3,678 |
| End-to-end turn p95 / max | 256 / 3,200 | 1,000 / 3,798 |

Keep the existing high-water policy. The reuse-only candidate completed
7.4% fewer turns and produced 32 samples at or above 16 MiB. Further
experiments need to distinguish time inside the writer from time waiting
on it and unrelated work on the same host. Evidence:
wal-bound-56-matched-{diagnostics,reuse}-01.jsonl and
wal-bound-56-matched-supervision-01.log.

The same-binary repeat (host-67-24h-01.jsonl) failed before restart
at 10,643 turns and 2,652 replays. Ten CLI operations timed out. Of the
ten direct operations in progress at the first failure, nine were waiting
for acceptance and one for completion. The longest measured writer queue
delay was 28.965 s, longer than the 25 s deadline. Writer work reached
22.336 s; background PASSIVE reached 24.133 s; the longest completed
foreground trim was 33.851 ms. The maxima need not describe the same
operation. The run did not reach final integrity or delivery validation.
Compare 5af5ee4 and 2a9550d with identical fixtures before attributing a
difference to the checkpoint policy.

The worker-only comparison used identical 540-second release workloads,
20 mixed workers, one restart, replay every fourth turn, 900 ms pauses
and three-second sampling. Both passed exact delivery, 20 restart replays
and SQLite integrity. The candidate disabled the writer's automatic
checkpoint while a healthy background worker ran, retaining the same
synchronous setting and high-water trim. It is not integrated.

| Metric | 5af5ee4 | 2a9550d |
| --- | ---: | ---: |
| Turns / same-epoch replays | 9,452 / 2,354 | 9,253 / 2,306 |
| Turn p95 upper bound / maximum, ms | 1,000 / 9,166 | 2,000 / 8,574 |
| Writer queue maximum, ms | 9,082 | 8,494 |
| Completed foreground trims | 3 | 25 |
| Peak sampled WAL, bytes | 40,742,712 | 49,159,872 |

A shorter maximum queue delay did not establish a consistent improvement.
The candidate completed 2.1% fewer turns and triggered more foreground
trims in this sequential pair. Keep the current defaults. Evidence:
wal-68-{base,candidate}-01.jsonl and wal-68-comparison-01.log.

## Native session lookup

An isolated SQLite 3.46.1 experiment on December 16 used an in-memory
timeline with 100,000 events, 200 historical session references and 11
warm samples per query. The same 200-ID query took a median 5.809 ms
without the index and 0.193 ms with it. A missing ID took 9.162 ms and
0.025 ms respectively. The planner moved from a timeline scan to an
expression-index lookup. Each run checked the exact set of returned IDs.
See picker-index-experiment-21-01.log for the harness and raw samples.
This isolates one query. It does not measure startup, cold disk reads,
provider latency or application performance against Paseo.

## Fresh and reused daemon homes

The 2026-12-15 Linux diagnostic used the optimized CLI from public source export
`d9e4d4f` and the two frozen source workers on an i5-14600K with Node 22.23.3.
Six rotating trials per program measured first authentication, shutdown and
restart on the same home. The benchmark verified the host identity across
each pair. The idle sample was 350 ms after connection.

| Program | Fresh median / p95 ms | Restart median / p95 ms | Fresh / restart median PSS MiB |
| --- | ---: | ---: | ---: |
| Pilsner release | 734 / 1,104 | 107 / 810 | 16.2 / 16.1 |
| Paseo 0.20.1 source | 5,273 / 7,527 | 5,021 / 8,391 | 775.1 / 738.8 |
| Paseo 0.21.3 source | 9,996 / 14,141 | 9,969 / 12,175 | 603.3 / 555.9 |

These figures include tsx and bootstrap helpers on the upstream side.
The OS page cache was not flushed. With six observations p95 and p99 are
the sample maximum. This is neither a production-package comparison nor a
desktop startup qualification. An earlier attempt stopped during 0.21.3
restart and required forced teardown. The completed rerun saved 18 pairs
with no forced exits in `host-startup-d9e4d4f-source-diagnostic-r2.json`
under the private evidence directory. See [method](../benchmarks/host_startup/README.md).

## Published packages under disk contention

The `patched-transport-2` smoke used fresh script-free installs and the
same Pilsner release binary. On 2026-12-15 all three products completed
one startup, three authenticated reconnects and three checked PTY round
trips each. The separate dependency checks verified the Express 4/5 split,
UUID v4, Markdown search tokens and an in-memory MCP tool exchange on each
reference. This single trial qualifies the fixtures, not performance.
Evidence: `published-transport-01.json`, SHA-256
`49a5ed24e5e0b1558b1379b93acb8f01ddd555d9f1b79156f8b548054cbc0f7c`.

The measurements below predate the patched dependency track. A separate
single-trial smoke on 2026-12-15 used the same Pilsner binaries and the
two `patched-spawn-1` reference installations. It passed startup, authenticated
reconnects and real PTY round trips for all three products. The first attempt
timed out while opening a project on 0.21.3 with a worker in disk sleep.
The repeat used unchanged timeouts. This qualifies the fixtures only.
Evidence: `published-patched-02.json`, SHA-256
`80713aa5d29d53020da1678af9ded7c91d53b864907fa35dbc45e199f2b84a93`.

The release-profile comparison was repeated on 2026-12-23 with 30 fresh and
30 warm starts per product using the pinned source workers. Pilsner used the
`941aeb56` release binary and a loopback-only sandbox.

| Program | Fresh median / p95 ms | Warm median / p95 ms | Fresh / warm median RSS MiB |
| --- | ---: | ---: | ---: |
| Pilsner release | 128 / 1,131 | 13 / 29 | 29.6 / 29.6 |
| Paseo 0.20.1 source | 5,306 / 12,214 | 4,087 / 8,600 | 956.2 / 895.6 |
| Paseo 0.21.3 source | 5,005 / 17,326 | 3,641 / 7,085 | 728.1 / 682.2 |

The complete raw result is
`/srv/meshify/.meshify-work/build/pilsner/evidence/host-startup-941aeb56.json`.
The benchmark includes upstream TypeScript bootstrap helpers and is a Linux
daemon comparison; it does not qualify packaged desktop startup on other OSes.

The 2026-12-15 Linux run compared that same optimized Community CLI and its
matching worker with the published npm packages for both pinned versions.
Each column shows median / p95 / p99 (nearest rank). Nine rotating starts
per product used new homes; each start contributed three authenticated
reconnects and three checked shell responses after warm-up. For nine samples
p95 and p99 both select the maximum.

| Measurement | Pilsner d9e4d4f | Paseo 0.21.3 | Paseo 0.20.1 |
| --- | ---: | ---: | ---: |
| HTTP ready, ms | 1,027 / 3,455 / 3,455 | 23,846 / 86,192 / 86,192 | 88,572 / 108,516 / 108,516 |
| Authenticated, ms | 1,028 / 3,459 / 3,459 | 23,851 / 86,209 / 86,209 | 88,578 / 108,522 / 108,522 |
| Reconnect, ms | 0.765 / 1.603 / 1.963 | 2.196 / 8.485 / 10.178 | 2.072 / 7.210 / 8.415 |
| Idle PSS, MiB | 15.4 / 16.9 / 16.9 | 404.9 / 468.3 / 468.3 | 612.3 / 653.0 / 653.0 |
| Idle RSS, MiB | 17.9 / 19.4 / 19.4 | 571.1 / 634.7 / 634.7 | 779.0 / 819.6 / 819.6 |
| PTY round trip, ms | 0.316 / 1.698 / 1.966 | 7.996 / 13.582 / 15.341 | 7.905 / 12.901 / 15.535 |

**Diagnostic only.** The machine exhibited severe I/O stalls. Two prior
attempts hit the 60 s startup budget. A 0.20.1 process was waiting on disk
before publishing a credential or listener. The completed run allowed 180 s
for every product and retained the full elapsed times. Repeat on quiet
reference hardware before interpreting startup differences. This measures
one local shell, not ten terminals under load or visible UI response.

Private evidence: `host-packages-d9e4d4f-r2.json` (SHA-256
`b018f9916c5b516d8f290e67bbf7e2b8b69c691819a8beb9441faec29d760eab`).
The two failed attempts have separate `.json.log` and `-probe.json.log`
files with the same revision prefix. See [benchmark procedure](../benchmarks/README.md).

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

## Multiplexed terminal delivery

At f3b730d, the optimized Linux host, worker and Rust client exchanged binary
frames on one loopback socket. Ten shell PTYs each completed 100 measured
rounds at each size after three warmups. All 3,000 replies matched the slot,
sequence and exact byte content. Times are milliseconds from sending input
through receipt of the complete reply, including concurrent traffic.

| Padding per PTY | Median | p95 | p99 | Maximum |
| --- | ---: | ---: | ---: | ---: |
| 1 byte | 0.508 | 0.775 | 0.823 | 0.932 |
| 4 KiB | 0.844 | 1.170 | 1.997 | 2.401 |
| 64 KiB | 2.171 | 5.167 | 5.965 | 10.891 |

The [procedure](../benchmarks/README.md) rotates send order. Raw sample
matrix: evidence/terminal-load-f3b730d-01.json, SHA-256
`ed75cfb52aef7147c753f409aedf22808f510a761bebb6410894f04c18537387`.
This is an SDK transport measurement without model traffic or rendering.
It does not establish the end-to-end keystroke or soak targets.

## Browser terminal under agent load

At a116c13 on Linux (i5-14600K, 96 GB), the release Rust host and worker
served the locked production web build to headless Chrome 155.0.8059.84
at 1440 x 900. Each condition measured 150 keypresses after eight warmups
with the xterm DOM renderer. Values are median / p95 / p99 in ms.

| Synthetic agents | Keydown to matching DOM | Keydown to next frame callback |
| ---: | ---: | ---: |
| 0 | 26.6 / 33.6 / 34.6 | 42.7 / 49.8 / 50.6 |
| 20 | 26.3 / 33.9 / 34.9 | 42.1 / 50.0 / 53.0 |

All 2,020 numbered agent deltas were preserved. During the 8.42 s loaded
window the browser received 83 agent stream frames. This exercises twenty
active host streams, not twenty simultaneously rendered conversations.
The DOM p95 was below 35 ms but the following animation callback was not.
Neither observation measures physical display latency. The installed desktop
and visible-output gate remains open. [Procedure](../benchmarks/README.md).
Evidence: terminal-browser-full-01.json, SHA-256
`7219d7d2f4995e5e32a6d2ee8fc5c46616072aaf5a5196293690d01b6084856d`.

An instrumented repeat with identical builds and sample counts matched
all 2,020 agent deltas. At 20 streams, p95 was 0.2 ms from keydown to
WebSocket send, 15.6 ms from send to matching reply, and 17.7 ms from
reply to DOM mutation. The complete path was 26.5 / 33.1 / 34.4 ms.
Stage percentiles are independent and cannot be summed. The observer
requests a new frame from the DOM callback, after xterm has already
rendered the changed rows. That additional wait is part of the probe.
Evidence: terminal-browser-stages-full-01.json, SHA-256
`13da50558e074f8aca1653f886aa2b8e2bcae7b1e2ed9df45990433e4093f859`.

## Packaged Linux terminal comparison

Package c759a21, probe 1709ca8, Linux i5-14600K. Electron 44.12.2
(Chromium 152.0.7977.169, 1300 x 842 on Xvfb) and headless Chrome
155.0.8059.84 (1440 x 900) used the same release CLI, worker and 83 web
files. Each row measures 150 keys after eight warmups, using xterm's DOM
renderer. Values are median / p95 / p99 milliseconds from keydown.

| Client | Active streams | Matching text in DOM | Next frame callback |
| --- | ---: | ---: | ---: |
| Electron | 0 | 26.7 / 34.3 / 34.4 | 43.1 / 50.2 / 51.5 |
| Electron | 20 | 27.4 / 34.3 / 34.6 | 43.3 / 50.1 / 50.7 |
| Chrome | 0 | 26.4 / 33.6 / 34.6 | 42.5 / 49.6 / 50.3 |
| Chrome | 20 | 26.9 / 33.6 / 34.1 | 42.4 / 49.7 / 50.0 |

The host preserved 2,140 and 2,000 numbered deltas respectively. The two
loaded clients observed 90 and 84 agent frames in their timing windows.
Loaded Electron p95 was 1.5 ms to send, 16.1 ms for the socket round trip
and 17.9 ms from arrival to matching text. The frame callback is scheduled
after the mutation. Neither probe observes actual display presentation.
The accelerated renderer and the visible-output gate are still open.

All six hundred sample timings, nearest-rank percentiles and package hashes
were checked independently. Reports (SHA-256):

- terminal-electron-79-01.json: `ead6242a36c77fcf24f764fa6b3500d99a5a7cdea226d7a76ea1c58d9c94e13b`
- terminal-chromium-79-01.json: `faae3131761a49a6b107ed41f8b8691930c2f4c8fb1c3f9f3b547d3e367461c9`

## Virtual display timing

The scrolling Linux Electron probe measured 39.28 ms p95 without agent
load and 41.89 ms with 20 streams on c759a21 (terminal-pixel-84-03.json).
The matching DOM percentiles were 33.8 and 34.1 ms. The display value
comes from a marker in the real xterm output on private Xvfb, not an
animation callback. The 35 ms visible-response target remains open.

An experiment using a synchronous xterm refresh for short in-viewport
replies was rejected. Both packages used the same host, worker, Electron,
and native engine; only the terminal runtime differed in the web source.
At 20 streams, with 150 measured keys after eight warmups per run:

| Workload | Baseline 0df0bd53 DOM / pixel p95 | Candidate 4dc12196 DOM / pixel p95 |
| --- | ---: | ---: |
| Printable reply | 32.0 / 35.83 ms | 17.3 / 38.30 ms |
| Printable reply, order reversed | 32.4 / 35.87 ms | 17.1 / 38.56 ms |
| Scrolling colored reply | 34.7 / 43.08 ms | 34.0 / 41.75 ms |

The immediate refresh changed the DOM earlier but did not improve the
observed typing response. Scrolling was outside the candidate path.
Every synthetic stream matched the generated sequence. Raw records:
terminal-85-type-{base,echo}-{01,02}.json and terminal-85-scroll-{base,echo}-01.json.
Repeat on accelerated display hardware before inferring device performance.

## Embedded diagram payload

In the isolated production web export for Mermaid 12.4.1 (2177718),
Chrome requested the 18,859,476-byte entry module (4,201,448 bytes gzip)
and two support scripts totaling 48,668 bytes (10,325 gzip) on startup.
The separate 5,705,918-byte diagram module (1,620,976 gzip) was not
requested at startup. Sizes are file measurements, not network timings.
All 83 files were smaller than the existing 24 MiB per-file limit.

The native implementation imports the renderer statically. The generated
source grew from 3,584,955 to 5,705,546 bytes, about 649 kB more compressed.
Measure the actual installed binary, Hermes bytecode and device startup
before treating this as acceptable for native distribution.

## Release gates

Measure cold desktop startup (40% faster) and idle daemon memory (50% less)
against the frozen references. Test below 100 ms p95 cached switches, below
35 ms p95 terminal echo under load, 60 fps long-scroll and subsecond usable
cached reconnect. Required loads include empty, 5/20, 25/250 and 100/2,000
projects/agents; 100,000 history rows; 20 concurrent streams; ten terminals;
large dirty repositories and mixed binary/text diffs; repeated recovery;
1,000 managed hosts; and a 24-hour stability run. These remain release gates.
