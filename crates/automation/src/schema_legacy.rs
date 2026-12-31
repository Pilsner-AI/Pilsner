//! Frozen upgrade steps for existing automation databases.
use super::*;

pub(super) fn upgrade(tx: &rusqlite::Transaction<'_>, version: i64) -> Result<()> {
    if version < 2 {
        tx.execute_batch(
            "CREATE TABLE imported_schedules(
               host_id TEXT NOT NULL, source_id TEXT NOT NULL, review_key TEXT NOT NULL,
               schedule_id TEXT NOT NULL UNIQUE, PRIMARY KEY(host_id,source_id)
             );
             PRAGMA user_version=2;",
        )?;
    }
    if version < 3 {
        tx.execute_batch(include_str!("003-history.sql"))?;
    }
    if version < 4 {
        tx.execute_batch(
            "CREATE TABLE schedule_edit_receipts(
                request_key TEXT PRIMARY KEY, digest BLOB NOT NULL
             );
             PRAGMA user_version=4;",
        )?;
    }
    if version < 5 {
        tx.execute_batch(include_str!("005-heartbeats.sql"))?;
    }
    if version < 6 {
        tx.execute_batch(
            "ALTER TABLE schedule_runs ADD COLUMN experiment_run_id TEXT; PRAGMA user_version=6;",
        )?;
    }
    if version < 7 {
        tx.execute_batch(
            "ALTER TABLE schedule_runs ADD COLUMN swarm_run_id TEXT;
             ALTER TABLE schedule_runs ADD COLUMN swarm_dispatch_token_hash TEXT;
             PRAGMA user_version=7;",
        )?;
    }
    if version < 8 {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS hub_swarm_reports(
                invocation TEXT PRIMARY KEY, request TEXT NOT NULL,
                created_at INTEGER NOT NULL, retry_at INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS hub_swarm_due ON hub_swarm_reports(retry_at,invocation);
             PRAGMA user_version=8;",
        )?;
    }
    if version < 9 {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS hub_workflow_outcomes(
                invocation TEXT PRIMARY KEY, origin TEXT NOT NULL, worker TEXT NOT NULL,
                run TEXT NOT NULL, workspace TEXT NOT NULL, local_run TEXT,
                expires_at INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS hub_workflow_scope ON hub_workflow_outcomes(origin,worker,invocation);
             PRAGMA user_version=9;",
        )?;
    }
    if version < 10 {
        tx.execute_batch(
            "ALTER TABLE hub_workflow_outcomes ADD COLUMN notices_ack INTEGER NOT NULL DEFAULT 0;
             PRAGMA user_version=10;",
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(db: &Connection) -> Result<Vec<(String, String, Option<String>)>> {
        let mut rows = db.prepare("SELECT type,name,sql FROM sqlite_schema ORDER BY type,name")?;
        Ok(rows
            .query_map([], |row| {
                let sql: Option<String> = row.get(2)?;
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    sql.map(|ddl| ddl.split_whitespace().collect::<Vec<_>>().join(" ")),
                ))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    #[test]
    fn baseline_matches_legacy_catalog_and_preserves_the_ledger() -> Result<()> {
        let fresh_home = tempfile::tempdir()?;
        let fresh = Store::open(fresh_home.path())?;
        let dir = tempfile::tempdir()?;
        let automation = dir.path().join("automation");
        fs::create_dir(&automation)?;
        let path = automation.join("schedules.db");
        let old = Connection::open(&path)?;
        old.execute_batch(include_str!("001-schedules.sql"))?;
        old.execute(
            "INSERT INTO schedules(id,spec,enabled,next_at) VALUES('fixture','{}',1,1234)",
            [],
        )?;
        drop(old);
        for _ in 0..2 {
            let upgraded = Store::open(dir.path())?;
            let fresh = catalog(&fresh.db)?;
            let migrated = catalog(&upgraded.db)?;
            assert_eq!(fresh.len(), migrated.len());
            for (left, right) in fresh.iter().zip(migrated.iter()) {
                assert_eq!(left, right, "{}", left.1);
            }
            let slot: (String, String, i64, i64) = upgraded.db.query_row(
                "SELECT id,spec,next_at,run_count FROM schedules",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            assert_eq!(slot, ("fixture".to_owned(), "{}".to_owned(), 1234, 0));
        }
        assert!(!fresh.dir.join("backups").exists());
        let mut snapshots = fs::read_dir(automation.join("backups"))?;
        let copy = Connection::open(snapshots.next().context("missing backup")??.path())?;
        assert!(snapshots.next().is_none());
        assert_eq!(
            copy.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
            1
        );
        assert_eq!(
            copy.query_row("SELECT next_at FROM schedules", [], |r| r.get::<_, i64>(0))?,
            1234
        );
        Ok(())
    }

    #[test]
    fn refuses_future_negative_and_occupied_unversioned_databases() -> Result<()> {
        for version in [-1, 0, SCHEMA_VERSION + 1] {
            let home = tempfile::tempdir()?;
            let dir = home.path().join("automation");
            fs::create_dir(&dir)?;
            let path = dir.join("schedules.db");
            let db = Connection::open(&path)?;
            db.execute_batch("CREATE TABLE keep(value INTEGER); INSERT INTO keep VALUES(7);")?;
            db.pragma_update(None, "user_version", version)?;
            drop(db);
            let original = fs::read(&path)?;
            assert!(Store::open(home.path()).is_err());
            assert_eq!(fs::read(&path)?, original);
            assert!(!dir.join("backups").exists());
        }
        Ok(())
    }
}
