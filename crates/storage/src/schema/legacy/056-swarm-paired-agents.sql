ALTER TABLE swarm_nodes ADD COLUMN paired_agent_json TEXT
    CHECK(paired_agent_json IS NULL OR json_type(paired_agent_json) = 'object');

-- Preserve the measurement ledger while extending its bounded receipt stages.
ALTER TABLE swarm_measurement_links RENAME TO old_swarm_measurement_links;
CREATE TABLE swarm_measurement_links (
    attempt_id TEXT PRIMARY KEY REFERENCES swarm_attempts(id) ON DELETE CASCADE,
    worker_id TEXT NOT NULL UNIQUE,
    remote_run_id TEXT,
    placement TEXT NOT NULL CHECK(placement IN ('measurement','agent')),
    stage TEXT NOT NULL DEFAULT 'starting' CHECK(stage IN
        ('starting','running','review','unconfirmed','kept','completed','failed','canceling','canceled','stopUnconfirmed')),
    kept_bytes INTEGER CHECK(kept_bytes IS NULL OR (placement='measurement' AND stage='kept' AND kept_bytes>=0)),
    CHECK(stage != 'kept' OR placement='measurement'),
    CHECK(stage != 'completed' OR (placement='agent' AND remote_run_id IS NOT NULL))
) STRICT;
INSERT INTO swarm_measurement_links(attempt_id,worker_id,remote_run_id,placement,stage,kept_bytes)
    SELECT attempt_id,worker_id,remote_run_id,'measurement',stage,kept_bytes FROM old_swarm_measurement_links;
DROP TABLE old_swarm_measurement_links;

CREATE TABLE paired_agent_requests (
    swarm_id TEXT NOT NULL REFERENCES swarms(id) ON DELETE CASCADE,
    device_id TEXT NOT NULL,
    request_id TEXT NOT NULL,
    deadline_epoch INTEGER NOT NULL,
    request_json TEXT NOT NULL CHECK(json_type(request_json)='object'),
    run_id TEXT UNIQUE REFERENCES swarm_runs(id) ON DELETE CASCADE,
    PRIMARY KEY(swarm_id,device_id,request_id)
) STRICT;
CREATE INDEX paired_agent_request_expiration ON paired_agent_requests(deadline_epoch) WHERE run_id IS NULL;

UPDATE host SET min_reader=56;
PRAGMA user_version=56;
