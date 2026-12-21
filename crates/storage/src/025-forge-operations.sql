-- Remote writes may be acknowledged after a session disappears.
-- Keep only resolved target facts and the returned PR reference, never its body.
CREATE TABLE forge_operations (
  kind TEXT NOT NULL DEFAULT 'forge' CHECK(kind='forge'),
  key TEXT PRIMARY KEY NOT NULL,
  target TEXT CHECK(target IS NULL OR json_valid(target)),
  created_number INTEGER CHECK(created_number IS NULL OR created_number > 0),
  created_url TEXT,
  CHECK((created_number IS NULL) = (created_url IS NULL)),
  FOREIGN KEY (kind,key) REFERENCES operations(kind,key)
);
UPDATE host SET min_reader=25;
PRAGMA user_version=25;
