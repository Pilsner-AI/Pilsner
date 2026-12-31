CREATE TABLE agent_graph_order (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    message_id TEXT NOT NULL UNIQUE REFERENCES agent_graph_messages(id) ON DELETE CASCADE,
    workspace_id TEXT NOT NULL,
    run_id TEXT
) STRICT;
CREATE INDEX agent_graph_order_workspace ON agent_graph_order(workspace_id, sequence);
CREATE INDEX agent_graph_order_run ON agent_graph_order(workspace_id, run_id, sequence);
INSERT INTO agent_graph_order(message_id,workspace_id,run_id)
    SELECT id,workspace_id,run_id FROM agent_graph_messages ORDER BY created_at,id;
CREATE TRIGGER agent_graph_order_insert AFTER INSERT ON agent_graph_messages
BEGIN
    INSERT INTO agent_graph_order(message_id,workspace_id,run_id)
        VALUES(NEW.id,NEW.workspace_id,NEW.run_id);
END;
UPDATE host SET min_reader=49;
PRAGMA user_version=49;
