//! Read the host-owned attachment references before inspecting upload files.
use super::{Connection, Context, Path, Result, SCHEMA_VERSION, Store, ensure, params};
use rusqlite::OpenFlags;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::{self, File, Metadata},
    io::{BufReader, ErrorKind, Read},
    path::Component,
    time::Duration,
};

const MAX_DB_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const MAX_WAL_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ROWS: i64 = 2_000_000;
const MAX_ROW_BYTES: i64 = 32 * 1024 * 1024;
const MAX_REF_BYTES: usize = 256 * 1024 * 1024;
const MAX_IDS: usize = 100_000;

impl Store {
    /// Read receipt IDs from a local host database or standalone backup.
    /// Callers must exclude writers and treat any error as a refusal to prune.
    pub fn protected_upload_ids(path: &Path) -> Result<BTreeSet<String>> {
        scan(path).map_err(|_| {
            anyhow::anyhow!(
                "could not verify upload references in the local database; refuse pruning"
            )
        })
    }
}

fn scan(path: &Path) -> Result<BTreeSet<String>> {
    ensure!(
        path.is_absolute() && path.file_name().is_some(),
        "invalid database path"
    );
    for part in path.ancestors().skip(1) {
        ensure!(
            !part.components().any(|c| matches!(c, Component::ParentDir))
                && part.symlink_metadata()?.is_dir(),
            "unsafe database directory"
        );
    }
    let main = regular(path, MAX_DB_BYTES)?.context("missing database")?;
    ensure!(main.len() >= 100, "empty or truncated database");
    let wal_path = sidecar(path, "-wal");
    let wal_meta = regular(Path::new(&wal_path), MAX_WAL_BYTES)?;
    let wal = wal_meta.as_ref().is_some_and(|m| m.len() != 0);
    let shm = regular(Path::new(&sidecar(path, "-shm")), MAX_WAL_BYTES)?.is_some();
    ensure!(!shm || wal_meta.is_some(), "WAL may be missing");
    ensure!(
        regular(Path::new(&sidecar(path, "-journal")), MAX_WAL_BYTES)?.is_none(),
        "rollback journal present"
    );
    if wal {
        validate_wal(Path::new(&wal_path))?;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let mut db = if wal {
        Connection::open_with_flags(path, flags)?
    } else {
        // The caller excludes writers. With no WAL frames, read the main
        // image without causing SQLite to create WAL or SHM sidecars.
        Connection::open_with_flags(immutable_uri(path)?, flags | OpenFlags::SQLITE_OPEN_URI)?
    };
    db.busy_timeout(Duration::from_secs(2))?;
    db.pragma_update(None, "trusted_schema", false)?;
    db.pragma_update(None, "query_only", true)?;
    let tx = db.transaction()?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    ensure!(
        (1..=SCHEMA_VERSION).contains(&version),
        "unknown host database version"
    );
    if wal {
        let mode: String = tx.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
        ensure!(mode == "wal", "database does not recognize its WAL");
    }
    let (host, reader): (String, i64) =
        tx.query_row("SELECT id,min_reader FROM host", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    ensure!(
        !host.is_empty() && (1..=version).contains(&reader),
        "invalid host reader version"
    );
    for table in [
        "host",
        "workspaces",
        "agents",
        "queue",
        "timeline",
        "operations",
    ] {
        ensure!(
            tx.prepare_cached("SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1")?
                .exists([table])?,
            "incomplete host schema"
        );
    }
    let check: String = tx.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
    ensure!(
        check == "ok" && !tx.prepare("PRAGMA foreign_key_check")?.exists([])?,
        "corrupt host database"
    );

    let mut ids = References::default();
    // v11 introduced the native attachment array. Pre-v11 snapshots may still
    // have history, so inspect their timeline as well.
    let attachments = tx
        .prepare("SELECT name FROM pragma_table_info('queue') WHERE name='attachments'")?
        .exists([])?;
    ensure!(
        attachments == (version >= 11),
        "unexpected host queue schema"
    );
    if attachments {
        let mut query = tx.prepare(
            "SELECT CASE WHEN octet_length(attachments)<=?1 THEN attachments END
             FROM queue LIMIT ?2",
        )?;
        let mut rows = query.query(params![MAX_ROW_BYTES, MAX_ROWS + 1])?;
        while let Some(row) = rows.next()? {
            let data = ids.payload(row)?;
            ids.collect(&data, false)?;
        }
    }
    {
        let mut query = tx.prepare(
            "SELECT CASE WHEN octet_length(data)<=?1 THEN json_object(
                'attachments',json_extract(data,'$.attachments'),
                'images',json_extract(data,'$.images')) END
             FROM timeline LIMIT ?2",
        )?;
        let mut rows = query.query(params![MAX_ROW_BYTES, MAX_ROWS + 1])?;
        while let Some(row) = rows.next()? {
            let data = ids.payload(row)?;
            if !data["attachments"].is_null() {
                ids.collect(&data["attachments"], false)?;
            }
            if !data["images"].is_null() {
                ids.collect(&data["images"], true)?;
            }
        }
    }
    tx.commit()?;
    Ok(ids.ids)
}

#[derive(Default)]
struct References {
    rows: i64,
    bytes: usize,
    ids: BTreeSet<String>,
}

impl References {
    fn payload(&mut self, row: &rusqlite::Row<'_>) -> Result<Value> {
        self.rows += 1;
        ensure!(
            self.rows <= MAX_ROWS,
            "upload reference scan row limit exceeded"
        );
        let data = row.get_ref(0)?.as_str()?;
        self.bytes = self.bytes.saturating_add(data.len());
        ensure!(
            self.bytes <= MAX_REF_BYTES,
            "upload reference scan byte limit exceeded"
        );
        Ok(serde_json::from_str(data)?)
    }

    fn collect(&mut self, data: &Value, images: bool) -> Result<()> {
        let data = data.as_array().context("invalid attachment array")?;
        for item in data {
            let id = item["id"].as_str();
            let path_id = item["path"].as_str().and_then(|path| {
                let mut parts = path.rsplit('/');
                parts.next()?;
                let id = parts.next()?;
                (parts.next()? == "uploads" && id.starts_with("upload_")).then_some(id)
            });
            let native = item["type"] == "uploaded_file"
                || (images
                    && (id.is_some_and(|id| id.starts_with("upload_")) || path_id.is_some()));
            if !native {
                continue;
            }
            let id = id
                .filter(|id| valid_id(id))
                .context("invalid upload reference")?;
            ensure!(
                path_id.is_none_or(|path_id| path_id == id),
                "upload ID mismatch"
            );
            self.ids.insert(id.to_owned());
            ensure!(
                self.ids.len() <= MAX_IDS,
                "upload reference scan ID limit exceeded"
            );
        }
        Ok(())
    }
}

fn immutable_uri(path: &Path) -> Result<String> {
    use std::fmt::Write;
    let mut uri = String::from("file:");
    for b in path
        .to_str()
        .context("invalid database path encoding")?
        .bytes()
    {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            uri.push(char::from(b));
        } else {
            write!(uri, "%{b:02X}")?;
        }
    }
    uri.push_str("?immutable=1");
    Ok(uri)
}

fn valid_id(id: &str) -> bool {
    let Some(uuid) = id.strip_prefix("upload_").filter(|u| u.len() == 36) else {
        return false;
    };
    uuid.bytes().enumerate().all(|(i, b)| match i {
        8 | 13 | 18 | 23 => b == b'-',
        14 => b == b'4',
        _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
    })
}

fn sidecar(path: &Path, suffix: &str) -> OsString {
    let mut file = path.as_os_str().to_owned();
    file.push(suffix);
    file
}

fn regular(path: &Path, limit: u64) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.is_file() && meta.len() <= limit,
                "unsafe or oversized database file"
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                ensure!(meta.nlink() == 1, "unexpected database link count");
            }
            Ok(Some(meta))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

// SQLite can silently ignore invalid WAL frames and still open an older view.
// A maintenance scan must reject torn frames or stale generations instead.
fn validate_wal(path: &Path) -> Result<()> {
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut wal = BufReader::new(file);
    let mut header = [0u8; 32];
    wal.read_exact(&mut header)?;
    let magic = word(&header[..4]);
    let page_size = word(&header[8..12]) as usize;
    ensure!(
        matches!(magic, 0x377f0682 | 0x377f0683)
            && word(&header[4..8]) == 3007000
            && (512..=65536).contains(&page_size)
            && page_size.is_power_of_two()
            && (size - 32).is_multiple_of((24 + page_size) as u64),
        "invalid WAL header or length"
    );
    let little = magic == 0x377f0682;
    let mut checksum = (0u32, 0u32);
    update_checksum(&header[..24], little, &mut checksum);
    ensure!(
        stored_checksum(&header[24..]) == checksum,
        "invalid WAL header checksum"
    );
    let mut frame = [0u8; 24];
    let mut page = vec![0; page_size];
    for _ in 0..(size - 32) / (24 + page_size) as u64 {
        wal.read_exact(&mut frame)?;
        wal.read_exact(&mut page)?;
        ensure!(
            word(&frame[..4]) != 0 && frame[8..16] == header[16..24],
            "invalid WAL frame"
        );
        update_checksum(&frame[..8], little, &mut checksum);
        update_checksum(&page, little, &mut checksum);
        ensure!(
            stored_checksum(&frame[16..]) == checksum,
            "invalid WAL frame checksum"
        );
    }
    Ok(())
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_be_bytes(bytes.try_into().expect("four bytes"))
}

fn stored_checksum(bytes: &[u8]) -> (u32, u32) {
    (word(&bytes[..4]), word(&bytes[4..]))
}

fn update_checksum(bytes: &[u8], little: bool, (a, b): &mut (u32, u32)) {
    let read = if little {
        u32::from_le_bytes
    } else {
        u32::from_be_bytes
    };
    for pair in bytes.as_chunks::<8>().0 {
        let x = read(pair[..4].try_into().expect("four bytes"));
        let y = read(pair[4..].try_into().expect("four bytes"));
        *a = a.wrapping_add(x).wrapping_add(*b);
        *b = b.wrapping_add(y).wrapping_add(*a);
    }
}

#[cfg(test)]
mod tests;
