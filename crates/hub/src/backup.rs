//! Offline command entry points for consistent Hub SQLite recovery.
use anyhow::{Context, Result, ensure};
use rusqlite::{
    Connection, OpenFlags,
    backup::{Backup, StepResult},
};
use std::{
    path::Path,
    time::{Duration, Instant},
};

fn sidecars(path: &Path) -> impl Iterator<Item = std::path::PathBuf> + '_ {
    ["-wal", "-shm", "-journal"].into_iter().map(|suffix| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        name.into()
    })
}

fn missing(path: &Path) -> Result<()> {
    match path.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => anyhow::bail!("destination or SQLite sidecar already exists"),
    }
}

fn identity(db: &Connection) -> Result<i64> {
    let version = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(
        (1..=crate::store::VERSION).contains(&version),
        "unsupported Hub SQLite schema version {version}"
    );
    for table in [
        "organizations",
        "triggers",
        "trigger_revisions",
        "receipts",
        "signed_deliveries",
        "runs",
        "workers",
        "audit",
    ] {
        ensure!(
            db.prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1")?
                .exists([table])?,
            "not a Hub SQLite database: missing {table}"
        );
    }
    Ok(version)
}

fn checkpointed(db: &Connection) -> Result<()> {
    let mode: String = db.query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))?;
    ensure!(
        mode == "delete",
        "Hub snapshot still depends on its journal"
    );
    let check: String = db.query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))?;
    ensure!(
        check == "ok",
        "Hub snapshot failed its SQLite integrity check"
    );
    ensure!(
        !db.prepare("PRAGMA foreign_key_check")?.exists([])?,
        "Hub snapshot contains invalid references"
    );
    Ok(())
}

fn copy(source: &Path, destination: &Path, restore: bool) -> Result<()> {
    ensure!(
        source.symlink_metadata()?.is_file(),
        "expected a regular Hub SQLite source file"
    );
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let meta = parent.symlink_metadata()?;
    ensure!(
        meta.is_dir(),
        "expected a directory for the Hub SQLite destination"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            meta.permissions().mode() & 0o077 == 0,
            "Hub SQLite destination directory must be private"
        );
    }
    for name in std::iter::once(destination.to_owned()).chain(sidecars(destination)) {
        missing(&name)?;
    }
    if restore {
        for sidecar in sidecars(source) {
            missing(&sidecar).context("restore requires a standalone Hub SQLite snapshot")?;
        }
    }
    let mut input = Connection::open_with_flags(
        source,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    input.pragma_update(None, "trusted_schema", false)?;
    input.busy_timeout(Duration::from_secs(5))?;
    let tx = input.transaction()?;
    let version = identity(&tx)?;
    let temp = tempfile::Builder::new()
        .prefix(".pilsner-hub-snapshot-")
        .tempfile_in(parent)?;
    {
        let mut output = Connection::open_with_flags(
            temp.path(),
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        output.pragma_update(None, "trusted_schema", false)?;
        {
            let backup = Backup::new(&tx, &mut output)?;
            let stop = Instant::now() + Duration::from_secs(60);
            loop {
                ensure!(Instant::now() < stop, "Hub SQLite snapshot timed out");
                match backup.step(256)? {
                    StepResult::Done => break,
                    StepResult::Busy | StepResult::Locked => {
                        std::thread::sleep(Duration::from_millis(25))
                    }
                    _ => {}
                }
            }
        }
        ensure!(
            identity(&output)? == version,
            "Hub snapshot schema version changed"
        );
        checkpointed(&output)?;
    }
    temp.as_file().sync_all()?;
    for sidecar in sidecars(destination) {
        missing(&sidecar)?;
    }
    // No path is visible under the requested name until it has passed validation.
    temp.persist_noclobber(destination)?;
    #[cfg(unix)]
    std::fs::File::open(parent)?.sync_all()?;
    Ok(())
}

/// Back up a running or stopped Hub SQLite database as a standalone file.
pub fn backup_sqlite(source: &Path, destination: &Path) -> Result<()> {
    copy(source, destination, false)
}

/// Restore a standalone backup to a new path without opening or upgrading the restored service.
pub fn restore_sqlite(snapshot: &Path, destination: &Path) -> Result<()> {
    copy(snapshot, destination, true)
}
