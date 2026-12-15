CREATE TABLE organizations (
    id TEXT PRIMARY KEY, title TEXT NOT NULL, created_ms INTEGER NOT NULL
) STRICT;
CREATE TABLE organization_keys (
    id TEXT PRIMARY KEY, org TEXT NOT NULL REFERENCES organizations(id),
    verifier BLOB NOT NULL UNIQUE, scopes TEXT NOT NULL, created_ms INTEGER NOT NULL, revoked_ms INTEGER
) STRICT;
CREATE TABLE workers (
    id TEXT PRIMARY KEY, org TEXT NOT NULL REFERENCES organizations(id),
    name TEXT NOT NULL, verifier BLOB NOT NULL UNIQUE, workspaces TEXT NOT NULL,
    created_ms INTEGER NOT NULL, last_seen_ms INTEGER, revoked_ms INTEGER,
    UNIQUE(org, name)
) STRICT;
CREATE TABLE triggers (
    org TEXT NOT NULL REFERENCES organizations(id), name TEXT NOT NULL,
    active_revision INTEGER NOT NULL, enabled INTEGER NOT NULL, webhook_verifier BLOB,
    schedule_interval_ms INTEGER, next_schedule_ms INTEGER,
    PRIMARY KEY (org, name)
) STRICT;
CREATE TABLE trigger_revisions (
    org TEXT NOT NULL, name TEXT NOT NULL, version INTEGER NOT NULL, authored TEXT NOT NULL,
    compiled TEXT NOT NULL, created_ms INTEGER NOT NULL,
    PRIMARY KEY (org, name, version), FOREIGN KEY (org, name) REFERENCES triggers(org, name)
) STRICT;
CREATE TABLE receipts (
    id TEXT PRIMARY KEY, org TEXT NOT NULL REFERENCES organizations(id), source TEXT NOT NULL,
    route TEXT NOT NULL, delivery_key TEXT NOT NULL, received_ms INTEGER NOT NULL,
    request TEXT NOT NULL, disposition TEXT,
    UNIQUE(org, source, route, delivery_key)
) STRICT;
CREATE TABLE signed_deliveries (
    org TEXT NOT NULL REFERENCES organizations(id), connection TEXT NOT NULL,
    fingerprint BLOB NOT NULL, receipt TEXT NOT NULL REFERENCES receipts(id),
    PRIMARY KEY(org, connection, fingerprint)
) STRICT;
CREATE TABLE runs (
    id TEXT PRIMARY KEY, org TEXT NOT NULL REFERENCES organizations(id), receipt TEXT NOT NULL REFERENCES receipts(id),
    trigger_name TEXT NOT NULL, trigger_revision INTEGER NOT NULL, workspace TEXT NOT NULL, agent TEXT NOT NULL,
    prompt TEXT NOT NULL, state TEXT NOT NULL, created_ms INTEGER NOT NULL, deadline_ms INTEGER NOT NULL,
    worker TEXT REFERENCES workers(id), lease_verifier BLOB, lease_until_ms INTEGER,
    attempts INTEGER NOT NULL DEFAULT 0, status_changed_ms INTEGER NOT NULL, details TEXT,
    UNIQUE(receipt, trigger_name),
    FOREIGN KEY (org, trigger_name, trigger_revision) REFERENCES trigger_revisions(org, name, version),
    CHECK (state IN ('queued','leased','running','succeeded','failed','interrupted','timed_out','rejected'))
) STRICT;
CREATE INDEX runs_inactivity ON runs(org, state, deadline_ms);
CREATE INDEX runs_dispatch ON runs(org, workspace, state, lease_until_ms, created_ms);
CREATE INDEX runs_receipt ON runs(receipt);
CREATE INDEX receipts_activity ON receipts(org, received_ms DESC, id);
CREATE INDEX schedules_due ON triggers(next_schedule_ms) WHERE enabled = 1 AND next_schedule_ms IS NOT NULL;
CREATE TABLE audit (
    sequence INTEGER PRIMARY KEY, org TEXT NOT NULL REFERENCES organizations(id), action TEXT NOT NULL,
    subject TEXT NOT NULL, time_ms INTEGER NOT NULL
) STRICT;
CREATE INDEX audit_org ON audit(org, sequence DESC);
PRAGMA user_version = 1;
