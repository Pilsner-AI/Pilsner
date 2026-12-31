ALTER TABLE swarm_nodes ADD COLUMN paired_measurement_json TEXT
    CHECK(paired_measurement_json IS NULL OR json_type(paired_measurement_json) = 'object');

-- Source ledger. Keep the remote run identity outside the graph and do not
-- accept a different run for a claim after either daemon reconnects.
CREATE TABLE swarm_measurement_links (
    attempt_id TEXT PRIMARY KEY REFERENCES swarm_attempts(id) ON DELETE CASCADE,
    worker_id TEXT NOT NULL UNIQUE,
    remote_run_id TEXT,
    stage TEXT NOT NULL DEFAULT 'starting' CHECK(stage IN
        ('starting','running','review','unconfirmed','kept','failed','canceling','canceled','stopUnconfirmed')),
    kept_bytes INTEGER CHECK(kept_bytes IS NULL OR (stage='kept' AND kept_bytes>=0))
) STRICT;

CREATE TABLE paired_measurement_receipts (
    source_host_id TEXT NOT NULL,
    source_run_id TEXT NOT NULL,
    source_attempt_id TEXT NOT NULL,
    source_worker_id TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    experiment_id TEXT NOT NULL,
    binding TEXT NOT NULL,
    deadline_at TEXT NOT NULL,
    device_id TEXT NOT NULL,
    membership_id TEXT NOT NULL,
    membership_revision INTEGER NOT NULL,
    experiment_run_id TEXT NOT NULL UNIQUE REFERENCES experiment_runs(id) ON DELETE RESTRICT,
    experiment_attempt_id TEXT NOT NULL UNIQUE REFERENCES experiment_attempts(id) ON DELETE RESTRICT,
    PRIMARY KEY(source_host_id,source_run_id,source_attempt_id)
) STRICT;

CREATE TABLE paired_measurement_cancellations (
    device_id TEXT NOT NULL,
    source_host_id TEXT NOT NULL,
    source_run_id TEXT NOT NULL,
    source_attempt_id TEXT NOT NULL,
    binding TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    experiment_id TEXT NOT NULL,
    source_worker_id TEXT NOT NULL,
    deadline_ms INTEGER NOT NULL,
    PRIMARY KEY(device_id,source_host_id,source_run_id,source_attempt_id)
) STRICT;
CREATE INDEX paired_measurement_cancellation_expiration ON paired_measurement_cancellations(deadline_ms);

UPDATE host SET min_reader=55;
PRAGMA user_version=55;
