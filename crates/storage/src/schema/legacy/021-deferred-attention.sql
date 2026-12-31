-- Distinguish a completed turn with a queued follow-up from a fresh prompt.
ALTER TABLE agents ADD COLUMN deferred_finish_at TEXT;
UPDATE host SET min_reader=21;
PRAGMA user_version=21;
