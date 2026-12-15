//! Publish only complete SQLite snapshots, including transactions still in WAL.
use super::*;
use std::fs;

fn snapshot(
    source: &Connection,
    destination: &Path,
    check: impl FnOnce(&Store) -> Result<()>,
) -> Result<()> {
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let staging = tempfile::Builder::new()
        .prefix(".pilsner-backup-")
        .tempfile_in(parent)?;
    source.backup(
        "main",
        staging.path(),
        None::<fn(rusqlite::backup::Progress)>,
    )?;
    {
        let copy = Connection::open_with_flags(
            staging.path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        copy.pragma_update(None, "trusted_schema", false)?;
        let mode: String = copy.query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))?;
        ensure!(mode == "delete", "backup still depends on a WAL");
        let ok: String = copy.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        ensure!(ok == "ok", "backup failed SQLite integrity check");
        let version: i64 = copy.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(
            version == source.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
            "backup schema mismatch"
        );
        ensure!(
            copy.query_row("SELECT id FROM host", [], |r| r.get::<_, String>(0))?
                == source.query_row("SELECT id FROM host", [], |r| r.get::<_, String>(0))?,
            "backup host mismatch"
        );
        check(&Store(copy))?;
    }
    staging.as_file().sync_all()?;
    staging.persist_noclobber(destination)?;
    #[cfg(unix)]
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

pub(super) fn before_upgrade(path: &Path, directory: &Path, version: i64) -> Result<()> {
    let mut folder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        folder.mode(0o700);
    }
    folder.recursive(true).create(directory)?;
    ensure!(
        directory.symlink_metadata()?.is_dir(),
        "invalid backup directory"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            fs::metadata(directory)?.permissions().mode() & 0o077 == 0,
            "backup directory must be private"
        );
    }
    // The migration connection has reserved the writer; a separate reader
    // takes the last committed snapshot without copying an in-flight migration.
    let source = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    source.busy_timeout(Duration::from_secs(5))?;
    let name = format!(
        "before-v{version}-to-v{SCHEMA_VERSION}-{}.db",
        id("snapshot")
    );
    snapshot(&source, &directory.join(name), |_| Ok(()))
}

impl Store {
    /// Read a consistent snapshot from a running or stopped local host without
    /// upgrading, creating, or taking ownership of the source.
    pub fn copy_host(source: &Path, destination: &Path) -> Result<String> {
        Self::copy_host_checked(source, destination, |_| Ok(()))
    }

    /// Validate the exact backup image while it is still staged and can be discarded.
    pub fn copy_host_checked(
        source: &Path,
        destination: &Path,
        check: impl FnOnce(&Store) -> Result<()>,
    ) -> Result<String> {
        ensure!(
            source.symlink_metadata()?.is_file(),
            "expected a local host database file"
        );
        let mut db =
            Connection::open_with_flags(source, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.pragma_update(None, "trusted_schema", false)?;
        let tx = db.transaction()?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(
            (1..=SCHEMA_VERSION).contains(&version),
            "unsupported backup schema {version}"
        );
        let (id, reader): (String, i64) =
            tx.query_row("SELECT id,min_reader FROM host", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        ensure!(
            !id.is_empty() && (1..=SCHEMA_VERSION).contains(&reader),
            "unsupported backup identity or reader"
        );
        for name in [
            "host",
            "projects",
            "workspaces",
            "agents",
            "timeline",
            "queue",
            "operations",
        ] {
            ensure!(
                tx.prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1")?
                    .exists([name])?,
                "incomplete host database: missing {name}"
            );
        }
        ensure!(
            !tx.prepare("PRAGMA foreign_key_check")?.exists([])?,
            "invalid database references"
        );
        snapshot(&tx, destination, check)?;
        Ok(id)
    }

    pub fn backup(&self, path: &Path) -> Result<()> {
        ensure!(!path.try_exists()?, "backup already exists");
        snapshot(&self.0, path, |_| Ok(()))
    }
}
