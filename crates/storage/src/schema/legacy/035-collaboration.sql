CREATE TABLE collaboration_memberships (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    subject_id TEXT NOT NULL,
    subject_kind TEXT NOT NULL CHECK(subject_kind IN ('person','agent','device')),
    role TEXT NOT NULL CHECK(role IN ('viewer','participant','editor','admin','agent')),
    revision INTEGER NOT NULL CHECK(revision > 0),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    expires_at TEXT,
    revoked INTEGER NOT NULL DEFAULT 0 CHECK(revoked IN (0,1)),
    UNIQUE(workspace_id, subject_id)
) STRICT;

CREATE TABLE collaboration_invites (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    invited_by TEXT NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('viewer','participant','editor','admin','agent')),
    token_digest TEXT NOT NULL UNIQUE,
    revision INTEGER NOT NULL CHECK(revision > 0),
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    accepted_at TEXT,
    revoked_at TEXT
) STRICT;

CREATE TABLE collaboration_presence (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    subject_id TEXT NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('viewer','participant','editor','admin','agent')),
    last_seen_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL,
    focused_agent_id TEXT,
    PRIMARY KEY(workspace_id, subject_id)
) WITHOUT ROWID, STRICT;

CREATE TABLE collaboration_audit (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    actor_id TEXT NOT NULL,
    action TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision > 0),
    at TEXT NOT NULL,
    subject_id TEXT
) STRICT;

CREATE INDEX collaboration_memberships_workspace
    ON collaboration_memberships(workspace_id, revoked, subject_id);
CREATE INDEX collaboration_invites_workspace
    ON collaboration_invites(workspace_id, revoked_at, expires_at);
CREATE INDEX collaboration_presence_expiry
    ON collaboration_presence(workspace_id, expires_at_ms);
CREATE INDEX collaboration_audit_workspace
    ON collaboration_audit(workspace_id, revision);

UPDATE host SET min_reader=35;
PRAGMA user_version=35;
