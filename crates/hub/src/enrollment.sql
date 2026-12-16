CREATE TABLE IF NOT EXISTS worker_enrollments (
    verifier TEXT PRIMARY KEY NOT NULL,
    issuer TEXT NOT NULL REFERENCES organization_keys(id),
    expires_ms BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS worker_enrollments_expiry ON worker_enrollments(expires_ms);
CREATE INDEX IF NOT EXISTS worker_enrollments_issuer ON worker_enrollments(issuer);
