ALTER TABLE runs ADD COLUMN run_order INTEGER NOT NULL DEFAULT 0;
UPDATE runs SET run_order = rowid;
CREATE UNIQUE INDEX runs_order ON runs(run_order);
CREATE INDEX runs_trigger_order ON runs(org, trigger_name, trigger_revision, run_order);
DROP INDEX runs_trigger_chain;
PRAGMA user_version = 3;
