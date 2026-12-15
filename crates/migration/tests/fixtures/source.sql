CREATE TABLE schema_versions(module TEXT PRIMARY KEY, version INTEGER NOT NULL, min_reader_version INTEGER NOT NULL);
INSERT INTO schema_versions VALUES ('timeline',2,2),('agent_message_queues',1,1);
CREATE TABLE timeline_scopes(
    id INTEGER PRIMARY KEY, agent_id TEXT NOT NULL, subagent_id TEXT, epoch TEXT NOT NULL,
    next_seq INTEGER NOT NULL, min_seq INTEGER NOT NULL, active_count INTEGER NOT NULL,
    active_max_seq_end INTEGER NOT NULL, retirement_count INTEGER NOT NULL, rewind TEXT, descriptor TEXT,
    child_retired INTEGER NOT NULL DEFAULT 0, provider_switch TEXT, active_segment_start_seq INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE timeline_rows(
    scope_id INTEGER NOT NULL, seq_start INTEGER NOT NULL, seq_end INTEGER NOT NULL, retired_by INTEGER,
    span_start INTEGER NOT NULL, identity TEXT, identity_live INTEGER NOT NULL, turn_id TEXT, turn_trigger INTEGER NOT NULL,
    item_type TEXT NOT NULL, client_message_id TEXT, row TEXT NOT NULL, PRIMARY KEY(scope_id, seq_start)
);
CREATE TABLE timeline_text(scope_id INTEGER NOT NULL, seq_start INTEGER NOT NULL, seq INTEGER NOT NULL,
    text_json TEXT NOT NULL, PRIMARY KEY(scope_id,seq_start,seq));
CREATE TABLE agent_message_queue_recipients(recipient_id TEXT PRIMARY KEY,next_seq INTEGER NOT NULL);
CREATE TABLE agent_message_queue_items(
    recipient_id TEXT NOT NULL REFERENCES agent_message_queue_recipients(recipient_id) ON DELETE CASCADE,
    id_json TEXT NOT NULL, seq INTEGER NOT NULL, enqueued_at TEXT NOT NULL,
    text_json TEXT NOT NULL, attachments_json TEXT NOT NULL, source_json TEXT, session_mode_json TEXT,
    provider_switch_json TEXT, unarchive INTEGER NOT NULL, clear_pending_permissions INTEGER NOT NULL,
    urgency TEXT, held INTEGER NOT NULL, state TEXT NOT NULL, dispatch_attempted_at TEXT, fingerprint_json TEXT,
    PRIMARY KEY(recipient_id,id_json), UNIQUE(recipient_id,seq)
);
