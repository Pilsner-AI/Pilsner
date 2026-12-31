CREATE TABLE schedules(
                    id TEXT PRIMARY KEY, spec TEXT NOT NULL, enabled INTEGER NOT NULL,
                    next_at INTEGER, last_run TEXT, last_status TEXT, last_attempt_at INTEGER
                 );
                 CREATE INDEX schedules_next ON schedules(enabled,next_at,id);
                 PRAGMA user_version=1;
