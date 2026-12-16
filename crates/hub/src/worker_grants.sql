CREATE TABLE IF NOT EXISTS worker_grant_revisions (
    worker TEXT PRIMARY KEY REFERENCES workers(id),
    revision BIGINT NOT NULL CHECK(revision > 0)
);
