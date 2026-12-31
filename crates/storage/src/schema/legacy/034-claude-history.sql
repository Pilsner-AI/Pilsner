ALTER TABLE provider_children ADD COLUMN provider TEXT NOT NULL DEFAULT 'codex'
  CHECK(provider IN ('codex','claude'));
ALTER TABLE provider_children ADD COLUMN description TEXT;

CREATE TABLE claude_plan_history (
    agent_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    markdown TEXT NOT NULL CHECK(length(markdown) BETWEEN 1 AND 32768),
    PRIMARY KEY(agent_id,seq),
    FOREIGN KEY(agent_id,seq) REFERENCES timeline(agent_id,seq) ON DELETE CASCADE
) WITHOUT ROWID, STRICT;

UPDATE host SET min_reader=34;
PRAGMA user_version=34;
