//! An independent connection dedicated to passive WAL maintenance.
use super::{Connection, HOST_SYNCHRONOUS, Result, SCHEMA_VERSION, ensure};
use rusqlite::OpenFlags;
use std::{path::Path, time::Duration};

pub struct WalCheckpoint(Connection);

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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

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
}
