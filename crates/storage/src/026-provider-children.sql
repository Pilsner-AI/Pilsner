CREATE TABLE provider_children (
  id TEXT PRIMARY KEY NOT NULL,
  parent_agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
  parent_subagent_id TEXT,
  position INTEGER NOT NULL CHECK(position BETWEEN 1 AND 64),
  thread_key BLOB UNIQUE NOT NULL CHECK(length(thread_key)=32),
  root_key BLOB NOT NULL CHECK(length(root_key)=32),
  call_id TEXT NOT NULL,
  epoch TEXT NOT NULL,
  status TEXT NOT NULL CHECK(status IN ('running','completed','failed','canceled')),
  depth INTEGER NOT NULL CHECK(depth BETWEEN 1 AND 16),
  next_seq INTEGER NOT NULL DEFAULT 1 CHECK(next_seq>=1),
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  UNIQUE(parent_agent_id,position),
  UNIQUE(parent_agent_id,root_key,id),
  FOREIGN KEY(parent_agent_id,root_key,parent_subagent_id)
    REFERENCES provider_children(parent_agent_id,root_key,id) ON DELETE CASCADE
);
CREATE TABLE provider_child_items (
  subagent_id TEXT NOT NULL REFERENCES provider_children(id) ON DELETE CASCADE,
  seq INTEGER NOT NULL CHECK(seq>=1),
  item TEXT NOT NULL CHECK(json_valid(item)),
  timestamp TEXT NOT NULL,
  PRIMARY KEY(subagent_id,seq)
) WITHOUT ROWID;
CREATE INDEX agent_live_session ON agents(provider,session_id) WHERE session_id IS NOT NULL;
CREATE TABLE provider_child_turns (
  ordinal INTEGER PRIMARY KEY,
  subagent_id TEXT NOT NULL REFERENCES provider_children(id) ON DELETE CASCADE,
  turn_key BLOB NOT NULL CHECK(length(turn_key)=32),
  UNIQUE(subagent_id,turn_key)
);
CREATE INDEX provider_child_turn_order ON provider_child_turns(subagent_id,ordinal);
CREATE TABLE provider_child_tools (
  subagent_id TEXT NOT NULL REFERENCES provider_children(id) ON DELETE CASCADE,
  item_key BLOB NOT NULL CHECK(length(item_key)=32),
  kind TEXT NOT NULL,
  completed INTEGER NOT NULL CHECK(completed IN (0,1)),
  PRIMARY KEY(subagent_id,item_key)
) WITHOUT ROWID;
UPDATE host SET min_reader=26;
PRAGMA user_version=26;
