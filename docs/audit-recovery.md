# Protect audit delivery during collector outages

Enterprise can reserve a durable audit backlog for required collectors.
Configure the outbox before relying on the collector for record retention:

```sh
pilsner-enterprise --db MANAGEMENT_DB --trust-file TRUST_JSON \
  audit-outbox-configure ORG --max-pending 50000 \
  --required-sink security-archive --required-sink compliance-archive
pilsner-enterprise --db MANAGEMENT_DB --trust-file TRUST_JSON \
  audit-outbox-status ORG
```

Use the same IDs as the `sink` fields in the separate collector configuration
files. A required stream pins every retained record that it has not
acknowledged, even past the normal age-based retention window. Registration
starts from the saved checkpoint, or the oldest retained record for a new
stream. It cannot recover records already pruned before registration.
Organizations with no required streams keep the existing retention behavior.

The limit is a count of records awaiting at least one required acknowledgment
(1 to 1,000,000 records per organization). It is independent of the
database's byte size and of records kept after delivery for normal retention.
If the limit is reached, Enterprise refuses to commit the new audited
operation and leaves already accepted events intact. A management HTTP
operation may return `503 audit_capacity_exhausted`; managed operations
that require an audit record fail closed. Keep monitoring both the backlog
count and the filesystem's free space.

Schedule `deliver-audit ORG --sink-file SINK_JSON` for every required
stream. Each invocation delivers one ordered page. Local delivery processes
for the same database, organization, and stream cannot overlap. A failed
request or partial acknowledgment leaves the checkpoint unchanged. If the
collector accepts a page but the sender restarts before committing its
checkpoint, the page is retried with the same sequence numbers. Configure
the receiver to deduplicate by stream and sequence; delivery is at least
once, not exactly once. Keep the database and its locks on a local filesystem.

When the backlog grows, check the failing collector first and restart
delivery from its saved checkpoint. You can raise capacity by running
`audit-outbox-configure ORG --max-pending NEW_LIMIT` without a new stream.
Lowering the limit does not discard any records. Required streams are
additive: replace an unavailable endpoint by restoring delivery under the
same stream ID and preserving the collector's deduplication state. There
is no command that silently drops an unacknowledged required stream.
Resume `audit-prune` after recovery to remove records that are both past
retention and acknowledged by all required streams.

The outbox protects sequence records. An explicit audit redaction policy
can still remove identifiers or pseudonyms from retained records, including
ones awaiting delivery. Keep the store and database backups private.
