-- Only public creation projections are retained. Never persist provider input or credentials here.
CREATE TABLE wire_creations (
    kind TEXT NOT NULL CHECK(kind IN ('workspace','agent')),
    key TEXT NOT NULL CHECK(length(key) BETWEEN 1 AND 512),
    digest BLOB NOT NULL CHECK(length(digest) = 32),
    snapshot TEXT NOT NULL CHECK(json_valid(snapshot)
        AND json_extract(snapshot,'$.kind') = kind
        AND json_extract(snapshot,'$.idempotencyKey') = key
        AND json_type(snapshot,'$.revision') = 'integer'
        AND json_extract(snapshot,'$.phase') IN
            ('accepted','workspace_ready','agent_ready','prompt_started','completed','failed')),
    stage TEXT CHECK(stage IN ('workspace','agent','prompt')),
    PRIMARY KEY(kind,key)
) WITHOUT ROWID;
CREATE INDEX wire_creation_unfinished ON wire_creations(stage) WHERE stage IS NOT NULL;
CREATE INDEX operations_by_resource ON operations(resource_id);
CREATE INDEX wire_creation_agent ON wire_creations(json_extract(snapshot,'$.agentId'));
CREATE INDEX wire_creation_workspace ON wire_creations(json_extract(snapshot,'$.workspaceId'));
-- Deleting a resource retires its historical descriptors but not its key.
CREATE TRIGGER wire_creation_retire_agent AFTER DELETE ON agents BEGIN
    UPDATE wire_creations SET snapshot=json_remove(snapshot,'$.agent')
    WHERE json_extract(snapshot,'$.agentId')=OLD.id;
END;
CREATE TRIGGER wire_creation_retire_workspace AFTER DELETE ON workspaces BEGIN
    UPDATE wire_creations SET snapshot=json_remove(snapshot,'$.workspace','$.agent')
    WHERE json_extract(snapshot,'$.workspaceId')=OLD.id;
END;
UPDATE host SET min_reader=27;
PRAGMA user_version=27;
