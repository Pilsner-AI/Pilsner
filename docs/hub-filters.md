# GitHub author association filters

Restrict GitHub issue, pull request or comment triggers using the actor's
repository association:

```yaml
on:
  github.issue_comment_created:
    filters:
      repo: example/project
      author_associations: [OWNER, MEMBER, COLLABORATOR]
```

The association names follow GitHub: `OWNER`, `MEMBER`, `COLLABORATOR`,
`CONTRIBUTOR`, `FIRST_TIME_CONTRIBUTOR`, `FIRST_TIMER`, `MANNEQUIN`, and
`NONE`. A missing association is distinct from an explicitly reported
`NONE`. An association list must be nonempty and cannot be used for
`github.push` or for non-GitHub sources. `from_users` is optional when an
association list is present. When specified, both constraints must pass;
an explicitly empty user list admits nobody.

The signed native webhook supplies the association. Hub uses the author of
the issue or pull request for corresponding item events, and the author
of the comment for comment events. If the sender is acting on someone
else's item, the other person's association cannot authorize the sender.
Missing or unrecognized provider values do not pass an association filter.
The generic provider event endpoint cannot assign this trusted field.

Hub stores the verified association with the normalized event. A replay of
an unmatched event uses that recorded fact and the current trigger
configuration. A duplicate provider delivery retains its original receipt
and run IDs. Old receipts without a verified association cannot pass the
new filter. Previously authored triggers without an association list keep
their existing provider user filtering.

This follows the pinned Hub v0.12.0 actor-association behavior for the native
GitHub event sources supported by Pilsner. It does not add other GitHub
event types or fetch association information from GitHub.

The signed event and receipt replay fixture runs on SQLite in the normal
Rust suite and PostgreSQL in `scripts/ci/hub_postgres.py`. Both use local
synthetic webhook deliveries.
