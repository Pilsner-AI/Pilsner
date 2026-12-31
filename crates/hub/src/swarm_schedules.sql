ALTER TABLE runs ADD COLUMN swarm_schedule TEXT;
CREATE INDEX hub_swarm_schedule_jobs ON runs(org,worker,trigger_name,trigger_revision,swarm_schedule,run_order)
    WHERE swarm_schedule IS NOT NULL;
