# Release readiness

Generated on 2026-12-25 from commit `1123c97e`.

The Linux x86_64 candidate package is available at
`/srv/meshify/.meshify-work/build/pilsner/release/pilsner-linux-x86_64-0.1.0-1123c97e.tar.gz`
with SHA-256 `f0d16b2b43e1f531cc82091af48b395f0263da1c223fda7865c7c7a4d53b331c`.
The package was built from the locked Rust release profile and includes the
CLI, terminal worker and legal notices. The release packager refuses to mark it
publishable while required evidence is absent.

Current ledger: 1,052 verified, 335 explicitly excluded, and 282 inventoried
rows. The remaining inventory is the unqualified upstream browser/UI scenario
set; real-provider scenarios are explicitly excluded because no vendor accounts
are available.

The following evidence is intentionally recorded as partial and does not open
the production gate:

- `native-qualification-20261225.json`: Linux passes; Windows, macOS, iOS and
  Android hosts are unavailable on this runner.
- `external-integration-20261225.json`: loopback Hub passes; no customer
  identity-provider tenant or external webhook credentials are configured.
- `commercial-qualification-20261225.json`: local issuer/billing fixtures pass;
  Stripe test-mode credentials are unavailable.
- The short 180-second host rehearsal passes. The 24-hour soak remains absent
  per the operator's no-soak direction.

Do not publish this artifact as a production release until those records are
replaced by passing qualifications and the remaining required parity rows are
closed. The release command is:

```text
python3 scripts/release_candidate.py --production \
  --release-dir /srv/meshify/.meshify-work/build/pilsner/cargo/prodrelease/release \
  --output-dir /srv/meshify/.meshify-work/build/pilsner/release \
  --evidence-dir /srv/meshify/.meshify-work/build/pilsner/evidence
```
