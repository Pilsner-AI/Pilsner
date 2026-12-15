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

All clocks in authority decisions are synthetic, so expiry is checked without
waiting for real leases to expire. The workload runs in one local process
with a shared HTTP pool, no external services, and no real credentials.
It does not test 1,000 operating system instances, WAN/TLS, central
PostgreSQL, a simultaneous 1,000-host refresh storm, or a fleet-wide
redistribution after retirement. Test times are observations, not release
targets or service guarantees.
