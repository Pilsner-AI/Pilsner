CREATE TABLE collaboration_comments (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    author_id TEXT NOT NULL,
    body TEXT NOT NULL,
    anchor_kind TEXT NOT NULL,
    anchor_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0 CHECK(deleted IN (0,1))
) STRICT;

CREATE TABLE collaboration_action_receipts (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    actor_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    action TEXT NOT NULL,
    idempotency_key TEXT NOT NULL,
    status TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE(workspace_id, idempotency_key)
) STRICT;

CREATE INDEX collaboration_comments_anchor ON collaboration_comments(workspace_id, anchor_kind, anchor_id, created_at);
CREATE INDEX collaboration_action_receipts_workspace ON collaboration_action_receipts(workspace_id, created_at);

UPDATE host SET min_reader=36;
PRAGMA user_version=36;
