CREATE TABLE IF NOT EXISTS hub_collaboration_memberships (
    id TEXT PRIMARY KEY,
    org TEXT NOT NULL,
    workspace TEXT NOT NULL,
    subject_id TEXT NOT NULL,
    subject_kind TEXT NOT NULL CHECK(subject_kind IN ('person','agent','device')),
    role TEXT NOT NULL CHECK(role IN ('viewer','participant','editor','admin','agent')),
    revision BIGINT NOT NULL CHECK(revision > 0),
    created_ms BIGINT NOT NULL,
    updated_ms BIGINT NOT NULL,
    expires_ms BIGINT,
    revoked_ms BIGINT,
    UNIQUE(org, workspace, subject_id)
);
CREATE TABLE IF NOT EXISTS hub_collaboration_invites (
    id TEXT PRIMARY KEY,
    org TEXT NOT NULL,
    workspace TEXT NOT NULL,
    invited_by TEXT NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('viewer','participant','editor','admin','agent')),
    token_digest BYTEA NOT NULL UNIQUE,
    revision BIGINT NOT NULL CHECK(revision > 0),
    created_ms BIGINT NOT NULL,
    expires_ms BIGINT NOT NULL,
    accepted_ms BIGINT,
    revoked_ms BIGINT
);
CREATE TABLE IF NOT EXISTS hub_collaboration_audit (
    id TEXT PRIMARY KEY,
    org TEXT NOT NULL,
    workspace TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    action TEXT NOT NULL,
    revision BIGINT NOT NULL CHECK(revision > 0),
    at_ms BIGINT NOT NULL,
    subject_id TEXT
);
CREATE INDEX IF NOT EXISTS hub_collaboration_memberships_scope ON hub_collaboration_memberships(org, workspace, revoked_ms, subject_id);
CREATE INDEX IF NOT EXISTS hub_collaboration_invites_scope ON hub_collaboration_invites(org, workspace, revoked_ms, expires_ms);
CREATE INDEX IF NOT EXISTS hub_collaboration_audit_scope ON hub_collaboration_audit(org, workspace, revision);
