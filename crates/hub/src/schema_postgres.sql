CREATE TABLE organizations (
    id TEXT PRIMARY KEY, title TEXT NOT NULL, created_ms BIGINT NOT NULL
);
CREATE TABLE organization_keys (
    id TEXT PRIMARY KEY, org TEXT NOT NULL REFERENCES organizations(id),
    verifier BYTEA NOT NULL UNIQUE, scopes TEXT NOT NULL, created_ms BIGINT NOT NULL, revoked_ms BIGINT
);
CREATE TABLE workers (
    id TEXT PRIMARY KEY, org TEXT NOT NULL REFERENCES organizations(id),
    name TEXT NOT NULL, verifier BYTEA NOT NULL UNIQUE, workspaces TEXT NOT NULL,
    created_ms BIGINT NOT NULL, last_seen_ms BIGINT, revoked_ms BIGINT,
    UNIQUE(org, name)
);
CREATE TABLE triggers (
    org TEXT NOT NULL REFERENCES organizations(id), name TEXT NOT NULL,
    active_revision BIGINT NOT NULL, enabled BOOLEAN NOT NULL, webhook_verifier BYTEA,
    schedule_interval_ms BIGINT, next_schedule_ms BIGINT,
    PRIMARY KEY (org, name)
);
CREATE TABLE trigger_revisions (
    org TEXT NOT NULL, name TEXT NOT NULL, version BIGINT NOT NULL, authored TEXT NOT NULL,
    compiled TEXT NOT NULL, created_ms BIGINT NOT NULL,
    PRIMARY KEY (org, name, version), FOREIGN KEY (org, name) REFERENCES triggers(org, name)
);
CREATE TABLE receipts (
    id TEXT PRIMARY KEY, org TEXT NOT NULL REFERENCES organizations(id), source TEXT NOT NULL,
    route TEXT NOT NULL, delivery_key TEXT NOT NULL, received_ms BIGINT NOT NULL,
    request TEXT NOT NULL, disposition TEXT,
    UNIQUE(org, source, route, delivery_key)
);
CREATE TABLE signed_deliveries (
    org TEXT NOT NULL REFERENCES organizations(id), connection TEXT NOT NULL,
    fingerprint BYTEA NOT NULL, receipt TEXT NOT NULL REFERENCES receipts(id),
    PRIMARY KEY(org, connection, fingerprint)
);
CREATE TABLE runs (
    id TEXT PRIMARY KEY, org TEXT NOT NULL REFERENCES organizations(id), receipt TEXT NOT NULL REFERENCES receipts(id),
    trigger_name TEXT NOT NULL, trigger_revision BIGINT NOT NULL, workspace TEXT NOT NULL, agent TEXT NOT NULL,
    prompt TEXT NOT NULL, state TEXT NOT NULL, created_ms BIGINT NOT NULL, deadline_ms BIGINT NOT NULL,
    worker TEXT REFERENCES workers(id), lease_verifier BYTEA, lease_until_ms BIGINT,
    attempts BIGINT NOT NULL DEFAULT 0, status_changed_ms BIGINT NOT NULL, details TEXT,
    continue_session BOOLEAN NOT NULL DEFAULT FALSE, resume_agent_id TEXT, local_agent_id TEXT,
    session_available BOOLEAN NOT NULL DEFAULT FALSE, run_order BIGINT NOT NULL UNIQUE,
    UNIQUE(receipt, trigger_name),
    FOREIGN KEY (org, trigger_name, trigger_revision) REFERENCES trigger_revisions(org, name, version),
    CHECK (state IN ('queued','leased','running','succeeded','failed','interrupted','timed_out','rejected'))
);
CREATE INDEX runs_inactivity ON runs(org, state, deadline_ms);
CREATE INDEX runs_dispatch ON runs(org, workspace, state, lease_until_ms, created_ms);
CREATE INDEX runs_receipt ON runs(receipt);
CREATE INDEX receipts_activity ON receipts(org, received_ms DESC, id);
CREATE INDEX schedules_due ON triggers(next_schedule_ms) WHERE enabled = TRUE AND next_schedule_ms IS NOT NULL;
CREATE TABLE audit (
    sequence BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, org TEXT NOT NULL REFERENCES organizations(id), action TEXT NOT NULL,
    subject TEXT NOT NULL, time_ms BIGINT NOT NULL
);
CREATE INDEX audit_org ON audit(org, sequence DESC);
CREATE INDEX runs_trigger_order ON runs(org, trigger_name, trigger_revision, run_order);
INSERT INTO pilsner_hub_schema_version (singleton, version) VALUES (TRUE, 3);
