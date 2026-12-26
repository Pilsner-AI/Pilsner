# Mock submission and rewind qualification

The isolated Rust host and fresh production Expo export passed all 29
submission cases and all four rewind cases in Chromium with no retries.
The test fixtures used a deterministic Mock adapter, local temporary profiles
and loopback networking. Claude- and Codex-shaped browser tool traces were
synthetic; a separate Rust execution test exercised queue and steer behavior
through the existing Codex process fixture.

The host now publishes durable turn starts and shares a turn ID across the
prompt, steers, stream, and history. The client advances through durable
lifecycle rows without rendering them or dropping recovery for real gaps.
The host advertises canonical prompt acknowledgement for new clients.
An attachment-only Mock prompt now completes.

Browser fixtures use bounded synthetic replies and tool events. They cover
pending and accepted prompts, rejection followed by retry, archive and
unarchive, and rewind across two clients without a catch-up request.
The browser assertions are unchanged.

Evidence under
`/srv/meshify/.meshify-work/build/pilsner/evidence/browser-155-rewind-and-submission/`:

- `submission-final.log`: 33/33 Chromium cases, 59.7 seconds.
- `submission-final-mock.log`: five Mock daemon integration tests.
- `turn-identity-execution.log`: the Rust queue and steer execution test.
- `reducers.log`: 151 timeline reducer tests.

The browser CLI was built with the Cycle 1 heading hunk from `6112e990`.
That hunk belongs to the integration branch; the worker's committed tests
and fixes end at `3ecdaa03`.
