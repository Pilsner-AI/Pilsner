# 1,000-machine fleet qualification

Run this opt-in fixture on the Meshify build volume:

```sh
PILSNER_OFFLINE=1 /srv/meshify/.meshify-work/projects/pilsner/scripts/meshify-run business \
  cargo test --locked --manifest-path enterprise/Cargo.toml \
  --test fleet_qualification -- --ignored --exact fleet_1000_distinct_enrolled_machines --nocapture
```

The fixture uses an actual management HTTP listener on a disposable loopback
port, a separate central SQLite database, and 16 concurrent logical clients.
It mints and consumes an enrollment challenge for each of 1,000 distinct
Ed25519 identities, installs a signed machine-specific policy for each, and
authenticates 1,000 policy fetches. A machine key cannot fetch for a different
machine. An extra machine outside the signed seat list cannot enroll, and an
over-capacity license is rejected even with a valid issuer signature.

The fixture stops management and then verifies each fetched license and
policy in its own SQLite store. It reopens every store and exercises the
same managed action with the lease valid, at the exact lease cutoff, and at
the exact license cutoff. At the license cutoff the policy returns Community
status; this test does not grant or exercise local owner access.

Management then reopens its original database, serves a surviving machine
from retained state, retires one machine through a signed revision, and
accepts a replacement with a different key. It confirms that the old key
cannot refresh. The current fixture checks 996 immediately available
survivors with a new license but no usable lease. It publishes the new
policy revision for all 1,000 current identities and reconciles those
survivors and the replacement. Three delayed survivors exercise the old
lease and license cutoffs during a management outage, then reconnect to
the reopened service. Earlier signed revisions cannot restore old authority.
The default eight-machine test exercises this sequence on a smaller fleet.

One completed run on 2026-12-15 used Rust 1.97.1's unoptimized test profile
on a Meshify workstation with an Intel Core i5-14600K. Wall times exclude
compilation. Latencies are per-machine over 16 concurrent lanes and include
HTTP and SQLite where applicable.

| Phase | Wall time | Machines/s | p50 | p95 | p99 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Mint and enroll | 253.56 s | 3.9 | 1,873.5 ms | 10,666.5 ms | 39,176.1 ms |
| Install signed policies | 40.70 s | 24.6 | 555.8 ms | 1,277.3 ms | 3,421.2 ms |
| Authenticate and fetch | 33.79 s | 29.6 | 467.6 ms | 901.5 ms | 1,825.9 ms |
| Offline install, reopen and expiry | 84.70 s | 11.8 | 1,080.5 ms | 2,699.9 ms | 4,875.8 ms |

The sampled management restart, retirement and replacement took 1.56 s.
The full fixture passed in 417.31 s of measured scenario time. This was a
single run on a shared development system; the high enrollment tail calls
for a controlled performance run before adopting a throughput objective.

## Enrollment investigation

Both enrollment steps run under the same SQLite connection lock and use
durable write transactions. They used to each verify and parse the entire
signed 1,000-seat license while holding that lock. The store now reads the
authoritative row in the transaction and caches the verified terms for up
to eight byte-identical envelopes. A different row or scope is verified
before use; time, membership and revocation are checked on each operation.
SQLite's full synchronization and enrollment's two durable writes are
unchanged.

To compare the cryptographic hot path with the durable write path, use the
same command with `--exact fleet_enrollment_latency`. It sends 300 authorized
status reads, then enrolls 200 machines with 16 concurrent lanes against a
new store with a full 1,000-seat license. These sequential unoptimized runs
used the same local workstation, command, fixtures and filesystem:

| Phase | Before wall / p95 / p99 | After wall / p95 / p99 |
| --- | --- | --- |
| 300 license status reads | 3.04 s / 345.0 ms / 474.6 ms | 0.04 s / 9.1 ms / 10.0 ms |
| 200 machine enrollments | 15.15 s / 3,211.7 ms / 3,278.4 ms | 17.23 s / 4,195.1 ms / 4,665.8 ms |

The read-heavy comparison isolates a large reduction in repeated
verification; the durable enrollment comparison does not show a latency
improvement. The shared machine was not quiet and storage contention was
not controlled, so the shorter runs do not explain the original enrollment
tail on their own.

The full post-change 1,000-machine fixture also passed:

| Phase | Wall time | p95 | p99 |
| --- | ---: | ---: | ---: |
| Mint and enroll | 121.13 s | 5,499.5 ms | 13,284.7 ms |
| Install signed policies | 60.56 s | 5,601.4 ms | 13,970.9 ms |
| Authenticate and fetch | 80.56 s | 3,198.6 ms | 4,589.4 ms |
| Offline install, reopen and expiry | 356.67 s | 17,943.2 ms | 25,723.4 ms |

The restart and sampled replacement took 5.09 s; total scenario time was
636.80 s. Host-wide I/O pressure (`/proc/pressure/io`, 10-second
average) was 39% some / 29% full at launch and reached 75% some / 50% full
in an observed offline-phase snapshot. System load average rose from
14.67 before the command to 44.56 at the end. The full run's enrollment
tail improved, while its other phases and total wall time became slower.
Neither single full run controlled system load or isolated disk flush
latency. Repeat alternating runs with a quiet disk before attributing
end-to-end enrollment latency changes to the cache.

All clocks in authority decisions are synthetic, so expiry is checked without
waiting for real leases to expire. The workload runs in one local process
with a shared HTTP pool, no external services, and no real credentials.
It does not test 1,000 operating system instances, WAN/TLS, central
PostgreSQL or a simultaneous 1,000-host refresh storm. Runs before the
redistribution fixture checked only sampled replacements. Test times are observations, not release
targets or service guarantees.

## Optimized build

At `0575683`, adding `--release` to the command above produced the following
single run with Rust 1.97.1, 16 concurrent lanes and 1,000 simulated machines.
The source log is `evidence/fleet-1000-0575683-01.log`.

| Phase | Wall time | Machines/s | p50 | p95 | p99 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Mint and enroll | 15.64 s | 63.9 | 224.2 ms | 521.3 ms | 777.8 ms |
| Install signed policies | 8.61 s | 116.1 | 115.8 ms | 242.5 ms | 512.1 ms |
| Authenticate and fetch | 7.84 s | 127.6 | 115.5 ms | 206.4 ms | 465.2 ms |
| Offline install, reopen and expiry | 20.83 s | 48.0 | 315.5 ms | 475.3 ms | 685.5 ms |

The restart, retirement and replacement sample took 0.08 s. Total scenario
time was 53.08 s, excluding compilation. This confirms functional behavior
under optimization. Build profile and host load differed between runs;
the times cannot establish a speedup or predict production fleet capacity.

## Complete redistribution after replacement

The 2026-12-21 release build with Rust 1.100.1 passed the expanded
`b9afcbae` fixture in 160.01 seconds, including 39.22 seconds for recovery.
The same 16 lanes handled the fleet. The log is
`evidence/fleet-redistribution-120-01.log`. This exercise explicitly drives
individual requests; the supervised refresh timer is tested separately.

| Phase | Machines | Wall time | p95 | p99 |
| --- | ---: | ---: | ---: | ---: |
| Mint and enroll | 1,000 | 54.93 s | 1,881.4 ms | 2,792.1 ms |
| Install signed policies | 1,000 | 24.46 s | 718.0 ms | 976.6 ms |
| Authenticate and fetch | 1,000 | 16.15 s | 542.9 ms | 2,472.1 ms |
| Offline install, reopen and expiry | 1,000 | 25.05 s | 543.7 ms | 1,255.9 ms |
| Refresh license without usable lease | 996 | 16.95 s | 447.5 ms | 566.2 ms |
| Distribute revision 2 | 1,000 | 9.49 s | 360.5 ms | 1,064.6 ms |
| Refresh survivors and replacement | 997 | 12.48 s | 368.9 ms | 662.5 ms |
| Reconnect delayed survivors | 3 | 0.14 s | 140.1 ms | 140.1 ms |

## Selected rollout and inventory

The subsequent `53b966c4` fixture previews one survivor, verifies that the
preview left its policy unavailable, publishes and repeats that assignment,
and checks the canary's local managed decision before publishing the rest
in groups of at most 100. It walks every inventory page before and after
the rollout and outage. After reconnection all 1,000 current enrollments
had fetched the new revision. Both the eight-machine and full optimized
cases passed on 2026-12-21 in 3.78 and 197.09 seconds respectively
(fleet-canary-123-release-01.log). The latter includes 59.19 seconds of
recovery. These timings include additional inventory and decision checks.
