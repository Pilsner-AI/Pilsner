CREATE TABLE agent_graph_messages (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    run_id TEXT,
    sender_id TEXT NOT NULL,
    recipient_id TEXT NOT NULL,
    body TEXT NOT NULL,
    idempotency_key TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL,
    delivered_at TEXT
) STRICT;
CREATE INDEX agent_graph_messages_scope ON agent_graph_messages(workspace_id, run_id, created_at, id);
CREATE INDEX agent_graph_messages_recipient ON agent_graph_messages(workspace_id, recipient_id, delivered_at, created_at);
UPDATE host SET min_reader=41;
PRAGMA user_version=41;
