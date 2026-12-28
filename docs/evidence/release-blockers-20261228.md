# Current release blockers

The source head is now `d76146b0`, which adds the current Android scanner
evidence, distribution rehearsal record, and authoritative permission-tail
refresh. The exact-source Linux
rehearsal ran at `6d49fb9c` before these documentation-only qualification
records were integrated; no product binary code changed in that interval.

Generated for candidate `ab967d6d` on 2026-12-28. The stable verifier
remains closed for these four parity rows:

- `MOBILE-12F92BA2FD89` — iOS composer keyboard scenario needs an actual iOS
  simulator or device run.
- `MOBILE-D60085C29D98` — Android pairing still lacks current-source QR and
  camera decode qualification.
- `WEB-31C214469EF0` — the complete provider task-list real-provider suite,
  including the Claude case, is not qualified.
- `DEPLOY-8BFFF76BB1B3` — native packaging, publication and the full release
  rehearsal remain incomplete for the current candidate.

Operational qualification is also incomplete for Windows, macOS, iOS and
Android release hosts, live external webhooks and customer identity, and a
current public Stripe endpoint and unattended collection.

The current candidate archive is
`/srv/meshify/.meshify-work/build/pilsner/release/current-e83de465/pilsner-linux-x86_64-0.2.0-beta.3-e83de465.tar.gz`
with SHA-256
`be5e266a7b8c3647c998362a3a3e2a7f441c9e9e3bcf55ae0e4b89fca1aed589`.
The Claude provider change in this candidate passes the focused Rust protocol
tests and removes the prior false refusal for explicit non-prompting modes.
The permission-steer browser case now passes through rejection, reload and
conversation order. The full background/monitor browser suite still fails in
the disposable Claude stream fixture, so `WEB-31C214469EF0` remains open.
