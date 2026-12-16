CREATE TABLE IF NOT EXISTS cli_authorizations (
    id TEXT PRIMARY KEY,
    device_verifier TEXT NOT NULL UNIQUE,
    user_verifier TEXT NOT NULL UNIQUE,
    source_verifier TEXT NOT NULL,
    expires_ms BIGINT NOT NULL,
    next_poll_ms BIGINT NOT NULL,
    interval_s BIGINT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('pending','approved','denied','disclosed')),
    org TEXT REFERENCES organizations(id),
    authorizer TEXT REFERENCES organization_keys(id),
    scopes TEXT
);
CREATE INDEX IF NOT EXISTS cli_authorizations_expiry ON cli_authorizations(expires_ms);
CREATE TABLE IF NOT EXISTS cli_delegations (
    child TEXT PRIMARY KEY REFERENCES organization_keys(id),
    parent TEXT NOT NULL REFERENCES organization_keys(id)
);
CREATE INDEX IF NOT EXISTS cli_delegations_parent ON cli_delegations(parent);
