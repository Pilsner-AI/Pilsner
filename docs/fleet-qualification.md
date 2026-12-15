# 1,000-machine fleet qualification

Run this opt-in fixture on the Meshify build volume:

```sh
PILSNER_OFFLINE=1 /srv/meshify/pilsner/checkout/scripts/meshify-run business \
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
cannot refresh, that a surviving machine cannot fetch a stale lease under
the new license revision, and that the replacement can install its new lease.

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

All clocks in authority decisions are synthetic, so expiry is checked without
waiting for real leases to expire. The workload runs in one local process
with a shared HTTP pool, no external services, and no real credentials.
It does not test 1,000 operating system instances, WAN/TLS, central
PostgreSQL, a simultaneous 1,000-host refresh storm, or a fleet-wide
redistribution after retirement. Test times are observations, not release
targets or service guarantees.
