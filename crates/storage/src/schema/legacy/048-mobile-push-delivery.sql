-- Old queue rows have neither the resource for authorization nor a recipient
-- snapshot. They cannot safely be replayed with the new delivery contract.
DELETE FROM mobile_push_outbox;
ALTER TABLE mobile_push_outbox ADD COLUMN resource_id TEXT NOT NULL DEFAULT '';
ALTER TABLE mobile_push_outbox ADD COLUMN transport TEXT NOT NULL DEFAULT 'socket'
    CHECK(transport IN ('socket','expo'));
ALTER TABLE mobile_push_outbox ADD COLUMN claim_id TEXT;
ALTER TABLE mobile_push_outbox ADD COLUMN ticket TEXT;
ALTER TABLE mobile_push_outbox ADD COLUMN completed_ms INTEGER;
ALTER TABLE mobile_push_outbox ADD COLUMN outcome TEXT
    CHECK(outcome IN ('handed_off','accepted','suppressed','failed'));
CREATE TABLE mobile_push_targets (
    event_id TEXT NOT NULL REFERENCES mobile_push_outbox(id) ON DELETE CASCADE,
    owner BLOB NOT NULL CHECK(length(owner)=32),
    fingerprint BLOB NOT NULL CHECK(length(fingerprint)=32),
    PRIMARY KEY(event_id,owner)
) STRICT;
CREATE INDEX mobile_push_targets_device ON mobile_push_targets(owner,fingerprint);
-- A fresh registration must never inherit outstanding alerts from a revoked one.
CREATE TRIGGER mobile_push_removed AFTER DELETE ON mobile_push_registrations
BEGIN
    DELETE FROM mobile_push_targets WHERE owner=OLD.owner AND fingerprint=OLD.fingerprint;
END;
CREATE TRIGGER mobile_push_rotated AFTER UPDATE OF fingerprint ON mobile_push_registrations
WHEN OLD.fingerprint != NEW.fingerprint
BEGIN
    DELETE FROM mobile_push_targets WHERE owner=OLD.owner AND fingerprint=OLD.fingerprint;
END;
UPDATE host SET min_reader=48;
PRAGMA user_version=48;
