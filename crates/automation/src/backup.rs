//! Preserve a complete, private copy before any automation schema upgrade.
use super::*;
use rusqlite::OpenFlags;

pub(super) fn before_upgrade(path: &Path, dir: &Path, version: i64) -> Result<()> {
    let backups = dir.join("backups");
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(&backups) {
        Ok(()) => (),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error.into()),
    }
    let metadata = backups.symlink_metadata()?;
    ensure!(metadata.is_dir(), "invalid automation backup directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            metadata.permissions().mode() & 0o077 == 0,
            "automation backup directory must be private"
        );
    }

    // The upgrade holds the writer reservation. Use a separate reader to
    // snapshot the last committed schema, including any pages still in WAL.
    let source = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    source.busy_timeout(Duration::from_secs(5))?;
    let staging = tempfile::Builder::new()
        .prefix(".schedules-")
        .tempfile_in(&backups)?;
    source.backup(
        "main",
        staging.path(),
        None::<fn(rusqlite::backup::Progress)>,
    )?;
    {
        let copy = Connection::open_with_flags(staging.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        copy.pragma_update(None, "trusted_schema", false)?;
        let mode: String = copy.query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))?;
        ensure!(mode == "delete", "automation backup still depends on a WAL");
        let check: String = copy.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        let copied_version: i64 =
            copy.pragma_query_value(None, "user_version", |row| row.get(0))?;
        ensure!(
            check == "ok" && version == copied_version,
            "invalid automation backup"
        );
    }
    staging.as_file().sync_all()?;
    let name = format!(
        "before-v{version}-to-v{SCHEMA_VERSION}-{}.db",
        Uuid::new_v4().simple()
    );
    staging.persist_noclobber(backups.join(name))?;
    #[cfg(unix)]
    {
        File::open(&backups)?.sync_all()?;
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}
