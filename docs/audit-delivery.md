# Audit delivery retries and status

Use a separate scheduler invocation for each organization and collector
stream. Each command takes the next ordered page after that stream's
durable checkpoint:

```sh
pilsner-enterprise --db MANAGEMENT_DB --trust-file TRUST_JSON \
  deliver-audit ORG --sink-file COLLECTOR_JSON --respect-backoff
pilsner-enterprise --db MANAGEMENT_DB --trust-file TRUST_JSON \
  audit-delivery-status ORG --sink STREAM_ID
```

The status reports how many retained records are pending, the last
acknowledged sequence, the range and time of the latest send, its outcome,
the last success time, and the retry deadline. It reports a numeric HTTP
status when available. It does not report the collector URL, credential,
response body, or audit payload. Management readers and administrators
can also use the authenticated
`GET /v1/organizations/{org}/audit/delivery/{sink}` endpoint for their
organization.

Transport, HTTP, and acknowledgment failures preserve the checkpoint and
schedule backoff starting at five seconds, doubling to at most 15 minutes.
A numeric `Retry-After` header can lengthen this interval up to the same
cap. HTTP date values are ignored. `--respect-backoff` exits successfully
with `status: "deferred"` and the Unix `retry_at` deadline if invoked early;
it sends no data. Without that flag an operator can try again immediately
after addressing the problem. A successful full acknowledgment clears
backoff in the same transaction as the checkpoint update.

If the last attempt remains `sending`, it may still be in flight or the
sender may have stopped before recording the outcome. The per-stream lock
prevents overlapping sends. After process exit, another invocation can
resume from the acknowledged checkpoint. A collector may already have
accepted that page; deduplicate by stream and sequence. The local sender
does not infer acceptance from a timeout or process exit.

Enable required-stream protection as described in
[audit recovery](audit-recovery.md) to retain pending records beyond normal
retention during outages. This retry metadata also applies to best-effort
delivery, but does not change retention. The operator still schedules
delivery; this does not start a background service. Use the same stream ID
and private database across restarts. Live collector deployments were not
part of the loopback qualification.
