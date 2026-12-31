CREATE TABLE mobile_push_registrations (
    owner BLOB PRIMARY KEY NOT NULL CHECK(length(owner)=32),
    fingerprint BLOB NOT NULL UNIQUE CHECK(length(fingerprint)=32),
    sealed BLOB NOT NULL CHECK(length(sealed) BETWEEN 28 AND 512),
    preferences TEXT CHECK(preferences IS NULL OR json_valid(preferences)),
    expires_ms INTEGER NOT NULL
) STRICT;
UPDATE host SET min_reader=30;
PRAGMA user_version=30;
