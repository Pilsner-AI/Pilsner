# Current release blockers

Generated for the latest release candidate on 2026-12-28. The stable verifier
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
