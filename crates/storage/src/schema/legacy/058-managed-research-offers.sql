CREATE TABLE managed_research_offers (
    binding TEXT PRIMARY KEY,
    device_id TEXT NOT NULL,
    expires_ms INTEGER NOT NULL,
    offer_json TEXT NOT NULL CHECK(json_valid(offer_json)),
    consumed INTEGER NOT NULL DEFAULT 0 CHECK(consumed IN (0, 1)),
    revoked INTEGER NOT NULL DEFAULT 0 CHECK(revoked IN (0, 1))
);
CREATE INDEX managed_research_offers_device ON managed_research_offers(device_id, expires_ms);

UPDATE host SET min_reader=58;
PRAGMA user_version=58;
