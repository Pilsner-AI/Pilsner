ALTER TABLE timeline ADD COLUMN retired_by INTEGER;
CREATE INDEX active_timeline ON timeline(agent_id,seq) WHERE retired_by IS NULL;
CREATE TABLE rewinds (
    agent_id TEXT NOT NULL REFERENCES agents(id),
    request_key TEXT NOT NULL,
    target INTEGER NOT NULL,
    head INTEGER NOT NULL,
    original_session TEXT NOT NULL,
    turns_before INTEGER NOT NULL,
    turns_removed INTEGER NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('pending','unknown','rejected','confirmed','abandoned')),
    replacement_session TEXT,
    marker INTEGER,
    created_at INTEGER NOT NULL DEFAULT(unixepoch()),
    PRIMARY KEY(agent_id,request_key)
);
CREATE UNIQUE INDEX pending_rewind ON rewinds(agent_id) WHERE status IN ('pending','unknown');
CREATE TRIGGER rewind_blocks_send BEFORE INSERT ON queue
WHEN NEW.dispatch='pending' AND EXISTS(SELECT 1 FROM rewinds WHERE agent_id=NEW.agent_id AND status IN ('pending','unknown'))
BEGIN SELECT RAISE(ABORT,'reconcile the pending conversation rewind before sending another prompt'); END;
CREATE TRIGGER rewind_blocks_agent_archive BEFORE UPDATE OF archived ON agents
WHEN NEW.archived=1 AND EXISTS(SELECT 1 FROM rewinds WHERE agent_id=NEW.id AND status IN ('pending','unknown'))
BEGIN SELECT RAISE(ABORT,'conversation rewind unresolved'); END;
CREATE TRIGGER rewind_blocks_workspace_archive BEFORE UPDATE OF archived ON workspaces
WHEN NEW.archived=1 AND EXISTS(SELECT 1 FROM agents a JOIN rewinds r ON r.agent_id=a.id WHERE a.workspace_id=NEW.id AND r.status IN ('pending','unknown'))
BEGIN SELECT RAISE(ABORT,'conversation rewind unresolved'); END;
PRAGMA user_version=5;
