CREATE TABLE memory_records (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    scope TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    source_session_id TEXT,
    source_artifact_id TEXT,
    revision INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    promoted_at TEXT
) STRICT;

CREATE VIRTUAL TABLE memory_fts USING fts5(title, body, content='memory_records', content_rowid='rowid');
CREATE TRIGGER memory_records_ai AFTER INSERT ON memory_records BEGIN INSERT INTO memory_fts(rowid,title,body) VALUES(new.rowid,new.title,new.body); END;
CREATE TRIGGER memory_records_ad AFTER DELETE ON memory_records BEGIN INSERT INTO memory_fts(memory_fts,rowid,title,body) VALUES('delete',old.rowid,old.title,old.body); END;
CREATE TRIGGER memory_records_au AFTER UPDATE ON memory_records BEGIN INSERT INTO memory_fts(memory_fts,rowid,title,body) VALUES('delete',old.rowid,old.title,old.body); INSERT INTO memory_fts(rowid,title,body) VALUES(new.rowid,new.title,new.body); END;
CREATE INDEX memory_workspace ON memory_records(workspace_id, scope, updated_at DESC);
UPDATE host SET min_reader=40;
PRAGMA user_version=40;
