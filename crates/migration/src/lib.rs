//! Offline, read-only import of Paseo v0.20.1 and v0.21.3 host records.
mod config;
mod records;
mod snapshot;
mod sqlite;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};

const IMPORT_KIND: &str = "pilsner-paseo-import-v1";
const UNSUPPORTED: &[&str] = &[
    "Schedule execution history, plugins and hooks, terminal sessions, and runtime/service state",
    "Provider credentials, executable overrides and arguments, environment, tool permissions, pairing keys and tokens",
    "Provider-specific session files or unverified handles, custom provider profiles, secrets and remote settings",
    "Worktree contents, uploads/attachment files, provider-native history and child/retired timeline scopes",
    "Plugin workspace metadata and project preferences (icons, archive state, cross-host keys)",
];

#[derive(Debug, Clone)]
pub struct MigrationOptions {
    pub source_home: PathBuf,
    pub destination: PathBuf,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MigrationReport {
    pub dry_run: bool,
    pub source_snapshot: String,
    pub already_imported: bool,
    pub schedules_disabled: usize,
    pub configuration_profiles: usize,
    pub sessions_resumable: usize,
    pub sessions_not_resumable: usize,
    pub queue_orphans_held: usize,
    pub projects: usize,
    pub workspaces: usize,
    pub worktrees: usize,
    pub agents: usize,
    pub timeline_items: usize,
    pub queued_held: usize,
    pub dispatching_held: usize,
    pub warnings: Vec<String>,
    pub unsupported: Vec<String>,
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
    ensure_no_sidecars(&destination)?;
    let capture = snapshot::capture(&source)?;
    if let Some(meta) = snapshot::metadata(&destination)? {
        ensure!(
            meta.is_file(),
            "destination already exists and is not an import file"
        );
        return reuse(&destination, &capture.digest, options.dry_run);
    }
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
    tx.execute_batch(include_str!("002-provider-mode.sql"))?;
    tx.execute_batch(include_str!("003-message-identity.sql"))?;
    tx.execute_batch(include_str!("../../storage/src/004-queue-sync.sql"))?;
    tx.execute_batch(include_str!("../../storage/src/005-rewind.sql"))?;
    tx.execute_batch(include_str!("../../storage/src/006-agent-usage.sql"))?;
    tx.execute_batch(include_str!("../../storage/src/007-thinking.sql"))?;
    tx.execute_batch(include_str!("../../storage/src/008-archive.sql"))?;
    tx.execute_batch(
        "CREATE TABLE paseo_import_marker (format TEXT NOT NULL, host_id TEXT NOT NULL, source_snapshot TEXT NOT NULL);
         CREATE TABLE paseo_import_configuration (singleton INTEGER PRIMARY KEY CHECK(singleton=1), config TEXT NOT NULL);
         CREATE TABLE paseo_import_agent_metadata (
            agent_id TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
            session_id TEXT,
            resumable INTEGER NOT NULL
         );
         CREATE TABLE paseo_import_queue_recipients (
            recipient_id TEXT PRIMARY KEY,
            source_next_seq INTEGER NOT NULL
         );
         CREATE TABLE paseo_import_queue_metadata (
            queue_id TEXT UNIQUE REFERENCES queue(id) ON DELETE SET NULL,
            recipient_id TEXT NOT NULL,
            original_id_json TEXT NOT NULL,
            source_seq INTEGER NOT NULL,
            enqueued_at TEXT NOT NULL,
            original_state TEXT NOT NULL,
            original_text_json TEXT NOT NULL,
            attachments_json TEXT NOT NULL,
            source_json TEXT,
            session_mode_json TEXT,
            provider_switch_json TEXT,
            unarchive INTEGER NOT NULL,
            clear_pending_permissions INTEGER NOT NULL,
            urgency TEXT,
            original_held INTEGER NOT NULL,
            dispatch_attempted_at TEXT,
            fingerprint_json TEXT,
            PRIMARY KEY(recipient_id, source_seq)
         );",
    )?;
    let mut report = MigrationReport {
        dry_run: options.dry_run,
        source_snapshot: capture.digest.clone(),
        unsupported: UNSUPPORTED.iter().map(|s| (*s).to_owned()).collect(),
        ..Default::default()
    };
    let host_id = records::host_id(&capture, &mut report)?;
    tx.execute("INSERT INTO host VALUES (?1, 1)", [&host_id])?;
    tx.execute(
        "INSERT INTO paseo_import_marker VALUES (?1, ?2, ?3)",
        params![IMPORT_KIND, host_id, capture.digest],
    )?;
    records::import(&capture, &tx, &host_id, &mut report)?;
    sqlite::import(capture.path(), &tx, &mut report)?;
    config::import(&capture, &tx, &mut report)?;
    // The archive transition backfills exact dates from imported workspace metadata.
    tx.execute_batch(include_str!("../../storage/src/009-archive-heads.sql"))?;
    tx.execute_batch(include_str!("../../storage/src/010-agent-options.sql"))?;
    tx.execute_batch(include_str!("../../storage/src/011-prompt-parts.sql"))?;
    tx.execute_batch(include_str!("../../storage/src/012-queue-sender.sql"))?;
    tx.execute_batch(include_str!("../../storage/src/013-provider-switch.sql"))?;
    tx.execute_batch(include_str!("../../storage/src/014-annotations.sql"))?;
    records::import_annotations(&capture, &tx, &mut report)?;
    tx.execute_batch(include_str!("../../storage/src/015-project-names.sql"))?;
    records::import_project_names(&capture, &tx)?;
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
    let connection = immutable(&path)?;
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
    ensure!(
        snapshot::metadata(&path)?.is_some_and(|current| snapshot::same(&info, &current)),
        "import database changed during rollback"
    );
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

fn reuse(path: &Path, fingerprint: &str, dry_run: bool) -> Result<MigrationReport> {
    let connection = immutable(path)?;
    let stored: String = connection
        .query_row(
            "SELECT i.report FROM imports i JOIN paseo_import_marker m ON m.format=i.source
         JOIN host h ON h.id=m.host_id WHERE i.source=?1 AND m.source_snapshot=?2",
            params![IMPORT_KIND, fingerprint],
            |row| row.get(0),
        )
        .context("destination already exists and is not an import of this exact snapshot")?;
    let mut report: MigrationReport =
        serde_json::from_str(&stored).context("invalid import receipt")?;
    ensure!(
        report.source_snapshot == fingerprint,
        "import receipt fingerprint does not match"
    );
    report.dry_run = dry_run;
    report.already_imported = true;
    Ok(report)
}

fn immutable(path: &Path) -> Result<Connection> {
    use std::fmt::Write as _;
    let path = path.as_os_str().as_encoded_bytes();
    let mut uri = String::from("file:");
    for &byte in path {
        if byte.is_ascii_alphanumeric() || b"/:._-".contains(&byte) {
            uri.push(byte.into());
        } else if cfg!(windows) && byte == b'\\' {
            uri.push('/');
        } else {
            write!(&mut uri, "%{byte:02X}")?;
        }
    }
    uri.push_str("?immutable=1");
    Ok(Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_URI,
    )?)
}

/// Read the report written in the same transaction as the imported records.
pub fn report(path: &Path) -> Result<serde_json::Value> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    let body: String = db.query_row(
        "SELECT report FROM imports WHERE source=?1",
        [IMPORT_KIND],
        |r| r.get(0),
    )?;
    Ok(serde_json::from_str(&body)?)
}

/// Export the reviewed, non-executable subset of the imported host settings.
pub fn configuration(path: &Path) -> Result<serde_json::Value> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    let body: Option<String> = db
        .query_row(
            "SELECT config FROM paseo_import_configuration WHERE singleton=1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match body {
        Some(body) => serde_json::from_str(&body)?,
        None => serde_json::json!({}),
    })
}
