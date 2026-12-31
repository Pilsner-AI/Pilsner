CREATE TABLE host (id TEXT PRIMARY KEY, min_reader INTEGER NOT NULL);
CREATE TABLE projects (
 id TEXT PRIMARY KEY, name TEXT NOT NULL, root TEXT UNIQUE NOT NULL, kind TEXT NOT NULL
);
CREATE TABLE workspaces (
 id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id),
 name TEXT NOT NULL, cwd TEXT NOT NULL, kind TEXT NOT NULL,
 archived INTEGER NOT NULL DEFAULT 0, background INTEGER NOT NULL DEFAULT 0,
 metadata TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX workspaces_by_cwd ON workspaces(cwd,archived);
CREATE TABLE agents (
 id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL REFERENCES workspaces(id),
 provider TEXT NOT NULL, model TEXT, title TEXT NOT NULL, status TEXT NOT NULL,
 session_id TEXT, parent_id TEXT REFERENCES agents(id), background INTEGER NOT NULL,
 archived INTEGER NOT NULL DEFAULT 0,
 created TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
 updated TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
 epoch INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX agent_directory ON agents(archived,updated);
CREATE INDEX agent_workspace ON agents(workspace_id,archived);
CREATE TABLE timeline (
 agent_id TEXT NOT NULL REFERENCES agents(id), seq INTEGER NOT NULL, kind TEXT NOT NULL,
 data TEXT NOT NULL CHECK(json_valid(data)),
 at TEXT NOT NULL DEFAULT(strftime('%Y-%m-%dT%H:%M:%fZ','now')),
 PRIMARY KEY(agent_id,seq)
) WITHOUT ROWID;
CREATE TABLE queue (
 ordinal INTEGER PRIMARY KEY, id TEXT UNIQUE NOT NULL, agent_id TEXT NOT NULL REFERENCES agents(id),
 prompt TEXT NOT NULL, held INTEGER NOT NULL DEFAULT 0, dispatch TEXT NOT NULL DEFAULT 'pending'
);
CREATE INDEX pending ON queue(agent_id,dispatch,ordinal);
CREATE TABLE operations (
 kind TEXT NOT NULL, key TEXT NOT NULL, digest BLOB NOT NULL, resource_id TEXT NOT NULL,
 phase TEXT NOT NULL, PRIMARY KEY(kind,key)
);
CREATE TABLE principals (
 id TEXT PRIMARY KEY, name TEXT NOT NULL, permissions TEXT NOT NULL, revoked INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE credentials (
 digest BLOB PRIMARY KEY, principal_id TEXT NOT NULL REFERENCES principals(id),
 expires INTEGER, one_use INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE schedules (
 id TEXT PRIMARY KEY, config TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 0,
 last_run INTEGER, next_run INTEGER
);
CREATE TABLE imports (
 source TEXT PRIMARY KEY, report TEXT NOT NULL, at INTEGER NOT NULL DEFAULT(unixepoch())
);
PRAGMA user_version=1;
