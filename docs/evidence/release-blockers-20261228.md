# Current release blockers

The source head is now `ef540d03`, which adds the current Android scanner
evidence and the distribution rehearsal record. The exact-source Linux
rehearsal ran at `6d49fb9c` before these documentation-only qualification
records were integrated; no product binary code changed in that interval.

Generated for candidate `ab967d6d` on 2026-12-28. The stable verifier
remains closed for these five parity rows:

- `MOBILE-12F92BA2FD89` — iOS composer keyboard scenario needs an actual iOS
  simulator or device run.
- `MOBILE-D60085C29D98` — Android pairing still lacks current-source QR and
  camera decode qualification.
- `WEB-31C214469EF0` — the complete provider task-list real-provider suite,
  including the Claude case, is not qualified.
- `WEB-B5D48DC9BC9F` — Codex is qualified, but the shared real-provider
  permission-steer row still needs the Claude case.
- `DEPLOY-8BFFF76BB1B3` — native packaging, publication and the full release
  rehearsal remain incomplete for the current candidate.

Operational qualification is also incomplete for Windows, macOS, iOS and
Android release hosts, live external webhooks and customer identity, and a
current public Stripe endpoint and unattended collection.

The current candidate archive is
`/srv/meshify/.meshify-work/build/pilsner/release/pilsner-linux-x86_64-0.2.0-beta.3-ab967d6d.tar.gz`
with SHA-256
`fdd100eb5841d401ff9704d72a0ee26dca0e9dfd6e45c9dd83943084976a3f61`.
The Claude provider change in this candidate passes the focused Rust protocol
tests and removes the prior false refusal for explicit non-prompting modes.
The full background/monitor browser suite still fails in the disposable
Claude stream fixture, so neither real-provider parity row was marked verified.
