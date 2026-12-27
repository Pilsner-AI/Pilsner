# Hub links in trigger replies

When the Hub has an explicit HTTPS public origin and a run has a recorded
agent, replies append an **Open in Pilsner** link. The link points to that run
in the Hub dashboard and carries only organization and run identifiers.
It has no daemon ID, agent ID, access key, or lease proof. The dashboard
requires the normal organization activity scope before loading a run. A
reply at its destination's length limit is delivered intact without a link.
Loopback HTTP and runs without a recorded agent do not get a link.

The SQLite and isolated PostgreSQL `trigger_reply_outputs` fixtures capture
two actual deliveries at a loopback receiver. They check the first and
continuing run have distinct links, and replies from an unbound run remain
unchanged. The Chromium test opens a pasted link in a fresh page, verifies
unauthenticated and wrong-key attempts show no run, and opens the exact run
after authorization. The scoped connector regression passes its existing
delivery, continuation, archive recovery, and reply budget checks.

Logs: `hub-188-reply-link-sqlite.log`, `hub-188-reply-link-postgres.log`,
`hub-188-reply-link-browser.log`, and `hub-188-reply-link-connector.log`.
This qualifies the authenticated Hub review destination. It does not open
the agent directly in Desktop, and no external integration account was used.
