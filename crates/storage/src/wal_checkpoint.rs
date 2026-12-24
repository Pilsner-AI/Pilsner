//! An independent connection dedicated to passive WAL maintenance.
use super::{Connection, HOST_SYNCHRONOUS, Result, SCHEMA_VERSION, Store, ensure};
use rusqlite::OpenFlags;
use std::{path::Path, time::Duration};

pub struct WalCheckpoint(Connection);

#[derive(Debug, Eq, PartialEq)]
pub enum CheckpointOutcome {
    Complete,
    Incomplete,
    Busy,
}

impl WalCheckpoint {
    /// Attach only to the already-open host database. Do not migrate, create,
    /// change journal mode, or wait for a lock held by another writer.
    pub fn open(path: &Path, host_id: &str) -> Result<Self> {
        let connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        connection.busy_timeout(Duration::ZERO)?;
        let id: String = connection.query_row("SELECT id FROM host", [], |row| row.get(0))?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let journal: String =
            connection.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
        ensure!(
            id == host_id && version == SCHEMA_VERSION && journal.eq_ignore_ascii_case("wal"),
            "checkpoint connection does not match the running host"
        );
        connection.pragma_update(None, "synchronous", HOST_SYNCHRONOUS)?;
        Ok(Self(connection))
    }

    pub fn passive(&self) -> Result<()> {
        self.0.execute_batch("PRAGMA wal_checkpoint(PASSIVE)")?;
        Ok(())
    }
    pub fn passive_outcome(&self) -> Result<CheckpointOutcome> {
        let (busy, frames, copied): (i64, i64, i64) =
            self.0
                .query_row("PRAGMA main.wal_checkpoint(PASSIVE)", [], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })?;
        Ok(if busy != 0 {
            CheckpointOutcome::Busy
        } else if frames > copied {
            CheckpointOutcome::Incomplete
        } else {
            CheckpointOutcome::Complete
        })
    }

    /// Reclaim a large WAL from the independent maintenance connection.
    /// Returns false when a reader snapshot still pins frames.
    pub fn trim(&self) -> Result<bool> {
        let timeout: i64 = self
            .0
            .pragma_query_value(None, "busy_timeout", |row| row.get(0))?;
        self.0.busy_timeout(Duration::from_millis(25))?;
        let result = self
            .0
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                row.get::<_, i64>(0)
            });
        self.0.pragma_update(None, "busy_timeout", timeout)?;
        Ok(result? == 0)
    }
}

impl Store {
    /// Set how much WAL SQLite may retain when it recycles the file. Live frames
    /// can temporarily exceed this size if a read snapshot is still using them.
    pub fn limit_reusable_wal(&self, bytes: u64) -> Result<()> {
        let limit = i64::try_from(bytes)?;
        self.0.pragma_update(None, "journal_size_limit", limit)?;
        Ok(())
    }

    /// Reclaim a large WAL without evicting readers or using the normal write timeout.
    /// Returns false if SQLite could not complete because another connection is active.
    pub fn trim_wal(&self) -> Result<bool> {
        let timeout: i64 = self
            .0
            .pragma_query_value(None, "busy_timeout", |row| row.get(0))?;
        self.0.busy_timeout(Duration::from_millis(25))?;
        let result = self
            .0
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                row.get::<_, i64>(0)
            });
        self.0.pragma_update(None, "busy_timeout", timeout)?;
        Ok(result? == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_only_attaches_to_the_correct_existing_host() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("host.db");
        assert!(WalCheckpoint::open(&path, "unknown").is_err());
        assert!(!path.exists());
        let mut writer = Store::open(&path)?;
        assert!(WalCheckpoint::open(&path, "different-host").is_err());
        let checkpoint = WalCheckpoint::open(&path, &writer.server_id()?)?;
        let synchronous: i64 = checkpoint
            .0
            .pragma_query_value(None, "synchronous", |row| row.get(0))?;
        assert_eq!(synchronous, 1); // SQLite NORMAL
        let autocheckpoint: i64 =
            writer
                .0
                .pragma_query_value(None, "wal_autocheckpoint", |row| row.get(0))?;
        assert_eq!(autocheckpoint, 1000);
        writer.checkpoint()?;
        let pages_before = std::fs::read(&path)?;
        let previous = writer.total_changes();
        let projects = writer.projects()?;
        assert!(projects.is_empty());
        assert_eq!(writer.total_changes(), previous);
        let project = writer.register("/checkpoint-fixture", "Fixture", false)?;
        assert!(writer.total_changes() > previous);
        assert_eq!(std::fs::read(&path)?, pages_before);
        checkpoint.passive()?;
        assert_ne!(std::fs::read(&path)?, pages_before);
        assert_eq!(writer.projects()?, [project]);
        Ok(())
    }

    #[test]
    fn trimming_yields_to_a_reader_and_reclaims_the_wal_afterward() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("host.db");
        let writer = Store::open(&path)?;
        writer.0.execute_batch(
            "CREATE TABLE checkpoint_fixture(data);
             INSERT INTO checkpoint_fixture VALUES (zeroblob(65536));",
        )?;
        let reader = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        reader.execute_batch("BEGIN")?;
        let count = || {
            reader.query_row("SELECT count(*) FROM checkpoint_fixture", [], |row| {
                row.get::<_, i64>(0)
            })
        };
        assert_eq!(count()?, 1);
        writer
            .0
            .execute_batch("INSERT INTO checkpoint_fixture VALUES (zeroblob(65536))")?;
        let wal = path.with_file_name("host.db-wal");
        let worker = WalCheckpoint::open(&path, &writer.server_id()?)?;
        assert_eq!(worker.passive_outcome()?, CheckpointOutcome::Incomplete);
        assert!(!worker.trim()?);
        assert!(wal.metadata()?.len() >= 65536);
        assert_eq!(count()?, 1);
        reader.execute_batch("COMMIT")?;
        assert_eq!(worker.passive_outcome()?, CheckpointOutcome::Complete);
        assert!(worker.trim()?);
        assert_eq!(wal.metadata()?.len(), 0);
        assert_eq!(count()?, 2);
        let timeout: i64 = writer
            .0
            .pragma_query_value(None, "busy_timeout", |row| row.get(0))?;
        assert_eq!(timeout, 5000);
        let sync: i64 = writer
            .0
            .pragma_query_value(None, "synchronous", |row| row.get(0))?;
        let auto: i64 = writer
            .0
            .pragma_query_value(None, "wal_autocheckpoint", |row| row.get(0))?;
        assert_eq!((sync, auto), (1, 1000));
        let integrity: String = writer
            .0
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        assert_eq!(integrity, "ok");
        Ok(())
    }

    #[test]
    fn recycling_wal_discards_excess_allocated_space() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("host.db");
        let wal = path.with_file_name("host.db-wal");
        let writer = Store::open(&path)?;
        let retained = 64 * 1024;
        writer.limit_reusable_wal(retained)?;
        writer.0.execute_batch(
            "CREATE TABLE checkpoint_fixture(data);
             INSERT INTO checkpoint_fixture VALUES (zeroblob(262144));",
        )?;
        assert!(wal.metadata()?.len() > retained);
        writer.checkpoint()?;
        writer
            .0
            .execute_batch("INSERT INTO checkpoint_fixture VALUES (1)")?;
        assert_eq!(wal.metadata()?.len(), retained);
        let count: i64 =
            writer
                .0
                .query_row("SELECT count(*) FROM checkpoint_fixture", [], |row| {
                    row.get(0)
                })?;
        assert_eq!(count, 2);
        Ok(())
    }
}
