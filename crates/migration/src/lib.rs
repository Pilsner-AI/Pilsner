//! Offline, read-only import of Paseo v0.20.1 and v0.21.3 host records.
mod records;
mod snapshot;
mod sqlite;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Serialize;
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const IMPORT_KIND: &str = "pilsner-paseo-import-v1";
const UNSUPPORTED: &[&str] = &[
    "Automation and schedules, plugins and hooks, terminal sessions, and runtime/service state",
    "Provider credentials and native handles, environment, tool permissions, pairing keys and tokens",
    "Worktree contents, uploads/attachment files, provider-native history and child/retired timeline scopes",
    "Plugin workspace metadata and project preferences (icons, archive state, cross-host keys)",
];

#[derive(Debug, Clone)]
pub struct MigrationOptions {
    pub source_home: PathBuf,
    pub destination: PathBuf,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MigrationReport {
    pub dry_run: bool,
    pub projects: usize,
    pub workspaces: usize,
    pub worktrees: usize,
    pub agents: usize,
    pub timeline_items: usize,
    pub queued_held: usize,
    pub dispatching_held: usize,
    pub warnings: Vec<String>,
    pub unsupported: Vec<&'static str>,
}

pub fn migrate(options: &MigrationOptions) -> Result<MigrationReport> {
    let source = options
        .source_home
        .canonicalize()
        .context("locate Paseo home")?;
    ensure!(source.is_dir(), "Paseo home is not a directory");
    let (parent, destination) = destination_path(&options.destination)?;
    ensure!(
        !destination.starts_with(&source),
        "destination must be outside the Paseo home"
    );
    ensure!(
        snapshot::metadata(&destination)?.is_none(),
        "destination already exists"
    );
    ensure_no_sidecars(&destination)?;

    let capture = snapshot::capture(&source)?;
    let staging = if options.dry_run {
        None
    } else {
        Some(
            tempfile::Builder::new()
                .prefix(".pilsner-import-")
                .tempfile_in(&parent)?,
        )
    };
    let mut target = if let Some(staging) = &staging {
        Connection::open(staging.path())?
    } else {
        Connection::open_in_memory()?
    };
    target.pragma_update(None, "foreign_keys", true)?;
    let tx = target.transaction()?;
    tx.execute_batch(include_str!("001-host.sql"))?;
    tx.execute_batch(
        "CREATE TABLE paseo_import_marker (format TEXT NOT NULL, host_id TEXT NOT NULL);
         CREATE TABLE paseo_import_agent_metadata (
            agent_id TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
            session_id TEXT
         );
         CREATE TABLE paseo_import_queue_metadata (
            queue_id TEXT PRIMARY KEY REFERENCES queue(id) ON DELETE CASCADE,
            original_id_json TEXT NOT NULL,
            source_seq INTEGER NOT NULL,
            enqueued_at TEXT NOT NULL,
            original_state TEXT NOT NULL,
            original_text_json TEXT NOT NULL
         );",
    )?;
    let mut report = MigrationReport {
        dry_run: options.dry_run,
        unsupported: UNSUPPORTED.to_vec(),
        ..Default::default()
    };
    let host_id = records::host_id(capture.path(), &mut report)?;
    tx.execute("INSERT INTO host VALUES (?1, 1)", [&host_id])?;
    tx.execute(
        "INSERT INTO paseo_import_marker VALUES (?1, ?2)",
        params![IMPORT_KIND, host_id],
    )?;
    records::import(&capture, &tx, &host_id, &mut report)?;
    sqlite::import(capture.path(), &tx, &mut report)?;
    ensure!(
        !tx.prepare("PRAGMA foreign_key_check")?.exists([])?,
        "foreign key verification failed"
    );
    tx.execute(
        "INSERT INTO imports(source, report) VALUES (?1, ?2)",
        params![IMPORT_KIND, serde_json::to_string(&report)?],
    )?;
    tx.commit()?;
    let integrity: String = target.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    ensure!(
        integrity == "ok",
        "import database integrity verification failed"
    );
    drop(target);

    if let Some(staging) = staging {
        staging.as_file().sync_all()?;
        ensure_no_sidecars(&destination)?;
        staging
            .persist_noclobber(&destination)
            .context("publish new import database")?;
        sync_dir(&parent).context("import was published, but directory sync failed")?;
    }
    Ok(report)
}

/// Park a previously imported database. Shut down Pilsner before invoking this.
pub fn rollback(path: &Path) -> Result<PathBuf> {
    let (parent, path) = destination_path(path)?;
    let info = snapshot::metadata(&path)?.context("import database does not exist")?;
    ensure!(info.is_file(), "import database must be a regular file");
    ensure_no_sidecars(&path)?;
    let connection = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let identifiable = connection
        .query_row(
            "SELECT 1 FROM paseo_import_marker m
             JOIN host h ON h.id=m.host_id JOIN imports i ON i.source=m.format
             WHERE m.format=?1 LIMIT 1",
            [IMPORT_KIND],
            |_| Ok(()),
        )
        .optional();
    ensure!(
        matches!(identifiable, Ok(Some(()))),
        "database is not a Pilsner Paseo import"
    );
    drop(connection);
    ensure_no_sidecars(&path)?;
    let parking = tempfile::Builder::new()
        .prefix(".pilsner-rollback-")
        .tempdir_in(&parent)?;
    let parked = parking
        .path()
        .join(path.file_name().context("database path has no filename")?);
    fs::rename(&path, &parked).context("park imported database")?;
    // From here on the database has moved; retain the private parking directory
    // even if a later operation reports an error.
    let retained = parking.keep();
    sync_dir(&retained)
        .with_context(|| format!("parked at {}, but directory sync failed", parked.display()))?;
    sync_dir(&parent).with_context(|| {
        format!(
            "parked at {}, but parent directory sync failed",
            parked.display()
        )
    })?;
    Ok(parked)
}

fn destination_path(path: &Path) -> Result<(PathBuf, PathBuf)> {
    let name = path
        .file_name()
        .context("database path must end in a file name")?;
    let raw_parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = raw_parent
        .canonicalize()
        .context("database parent directory must exist")?;
    ensure!(parent.is_dir(), "database parent is not a directory");
    let destination = parent.join(name);
    Ok((parent, destination))
}

fn ensure_no_sidecars(path: &Path) -> Result<()> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        ensure!(
            snapshot::metadata(Path::new(&name))?.is_none(),
            "database has SQLite sidecars; stop Pilsner and close the database cleanly"
        );
    }
    Ok(())
}

fn sync_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn fresh_host_id() -> String {
    format!("srv_{}", Uuid::new_v4().simple())
}

/// Read the report written in the same transaction as the imported records.
pub fn report(path: &Path) -> Result<serde_json::Value> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let body: String = db.query_row(
        "SELECT report FROM imports WHERE source=?1",
        [IMPORT_KIND],
        |r| r.get(0),
    )?;
    Ok(serde_json::from_str(&body)?)
}
