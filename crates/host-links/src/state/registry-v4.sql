-- Baseline for a new host link registry. Legacy databases use the original ALTER steps.
CREATE TABLE hosts (id TEXT PRIMARY KEY, relay TEXT NOT NULL, key BLOB NOT NULL,
                     device_id TEXT NOT NULL, scope TEXT NOT NULL, secret TEXT NOT NULL, label TEXT, observation INTEGER, observed_at INTEGER, metadata TEXT NOT NULL DEFAULT '{}', enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0,1)));
