//! Offline, read-only import of Paseo v0.20.1 and v0.21.3 host records.
mod config;
mod records;
#[cfg(test)]
mod recovery_tests;
mod snapshot;
mod sqlite;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::ErrorKind,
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
    migrate_with(options, |_| {})
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    BeforeCommit,
    BeforePublish,
    Published,
}

fn migrate_with(
    options: &MigrationOptions,
    mut checkpoint: impl FnMut(Stage),
) -> Result<MigrationReport> {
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
    if snapshot::metadata(&destination)?.is_some() {
        return reuse(&destination, &capture.digest, options.dry_run);
    }
    // Keep SQLite's staging files private. Preview uses the same disk-backed
    // database under the snapshot so a large history need not fit in memory.
    let staging_dir = if options.dry_run {
        None
    } else {
        Some(snapshot::private_tempdir(".pilsner-import-", &parent)?)
    };
    let staging = tempfile::Builder::new().prefix("database-").tempfile_in(
        staging_dir
            .as_ref()
            .map_or_else(|| capture.path(), tempfile::TempDir::path),
    )?;
    let mut target = Connection::open(staging.path())?;
    let mode: String = target.query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))?;
    ensure!(
        mode == "delete",
        "could not enable a standalone staging database"
    );
    target.pragma_update(None, "temp_store", "FILE")?;
    target.pragma_update(None, "foreign_keys", true)?;
    let tx = target.transaction()?;
    tx.execute_batch(include_str!("001-host.sql"))?;
    tx.execute_batch(include_str!("002-provider-mode.sql"))?;
    tx.execute_batch(include_str!("003-message-identity.sql"))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/004-queue-sync.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/005-rewind.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/006-agent-usage.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/007-thinking.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/008-archive.sql"
    ))?;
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
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/009-archive-heads.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/010-agent-options.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/011-prompt-parts.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/012-queue-sender.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/013-provider-switch.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/014-annotations.sql"
    ))?;
    records::import_annotations(&capture, &tx, &mut report)?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/015-project-names.sql"
    ))?;
    records::import_project_names(&capture, &tx)?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/016-agent-instructions.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/017-scheduled-workspaces.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/018-send-outcomes.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/019-project-icons.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/020-agent-attention.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/021-deferred-attention.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/022-turn-output.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/023-agent-environment.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/024-session-attachments.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/025-forge-operations.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/026-provider-children.sql"
    ))?;
    tx.execute_batch(include_str!(
        "../../storage/src/schema/legacy/027-wire-creations.sql"
    ))?;
    ensure!(
        !tx.prepare("PRAGMA foreign_key_check")?.exists([])?,
        "foreign key verification failed"
    );
    tx.execute(
        "INSERT INTO imports(source, report) VALUES (?1, ?2)",
        params![IMPORT_KIND, serde_json::to_string(&report)?],
    )?;
    checkpoint(Stage::BeforeCommit);
    tx.commit()?;
    let integrity: String = target.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    ensure!(
        integrity == "ok",
        "import database integrity verification failed"
    );
    target.close().map_err(|(_, error)| error)?;
    ensure_no_sidecars(staging.path())?;

    if !options.dry_run {
        staging.as_file().sync_all()?;
        checkpoint(Stage::BeforePublish);
        ensure_no_sidecars(&destination)?;
        match staging.persist_noclobber(&destination) {
            Ok(_) => checkpoint(Stage::Published),
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {
                return reuse(&destination, &capture.digest, false);
            }
            Err(error) => return Err(error).context("publish new import database"),
        }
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
    let parking = snapshot::private_tempdir(".pilsner-rollback-", &parent)?;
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
    ensure_no_sidecars(path)?;
    ensure!(
        snapshot::metadata(path)?.is_some_and(|info| info.is_file()),
        "destination already exists and is not an import file"
    );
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
    let integrity: String = connection.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    ensure!(
        integrity == "ok",
        "existing import database integrity verification failed"
    );
    connection.close().map_err(|(_, error)| error)?;
    ensure_no_sidecars(path)?;
    if !dry_run {
        // A prior process may have published the file before syncing its name.
        sync_dir(path.parent().context("import database has no parent")?)
            .context("import exists, but directory sync failed")?;
    }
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
