# Scheduled fleet policy refresh

Run `refresh-policy` as a foreground process supervised on each enrolled
machine. Use the same local policy database and trust keys as the managed
host, and the private key used for machine enrollment.

```sh
pilsner-enterprise --db /path/to/host-policy.sqlite --trust-file /path/to/trust.json \
  refresh-policy ORG MACHINE --management-origin https://management.example \
  --key-file /path/to/machine.key
```

The first fetch happens immediately. With a valid lease, the next fetch waits
up to `--interval-seconds` (default 300, range 2 to 3600). It checks sooner
near expiry, using at most half the lease's remaining lifetime and waiting
at least one second. After a failed fetch, failed reconciliation or absent
lease, retry delays begin at one second and double up to
`--retry-max-seconds` (default the smaller of 60 and the refresh interval).
A valid lease resets the retry delay. Missed intervals do not accumulate.

By default each organization and machine pair gets stable, separate offsets
for scheduled fetches and retries. After the lease and retry bounds above
are applied, the process subtracts up to 20% of the delay, rounded down to
whole seconds. For example, a 300-second interval becomes 240-300 seconds
and a 60-second retry becomes 48-60 seconds. Use `--stagger-percent 0`
for an exact cadence or choose a value up to 50. The offset never delays
the initial fetch or extends a lease. Stagger service starts separately
when deploying many machines together.

Each machine request is authenticated with a fresh proof and uses the same
eight-second HTTP deadline, certificate verification, and bounded response
as one-shot reconciliation. There is one attempt at a time. On a local
filesystem, the scheduled and one-shot CLI commands also share an exclusive
`.fleet-refresh.lock` sidecar for the database. Keep the sidecar in place;
the OS releases its lock when the process exits. Use one supported database
path per managed host.

On Ctrl-C or Unix SIGTERM, the process cancels a pending network request or
retry wait and stops. If a local reconciliation transaction has already
started, it finishes before the process releases the lock. The CLI emits
JSON status on each completed attempt, including the next delay, and sends
failures to stderr. Keep the process supervised and monitor repeated failures
or a missing effective policy revision.

Fetching never extends a signed lease. During an outage the local host can
use its previously verified policy until the exact signed expiry. Managed
operations fail closed when there is no matching policy for an active
license. A license renewal without a replacement policy does not make the
old policy valid again. A retired or reset machine cannot refresh with the
old enrollment key. Its cached lease still expires under its signed bounds.

This command uses the existing machine enrollment and one-shot API. It
does not issue policies, configure a system service, or implement a
fleet-wide rollout.
