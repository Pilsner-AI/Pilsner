//! Bounded metadata reads from an explicitly selected, immutable Codex SQLite snapshot.
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

const SCAN_LIMIT: u32 = 500;

pub struct CodexThreadMetadata {
    pub cwd: String,
    pub updated_ms: i64,
}

pub fn codex_thread_metadata(path: &Path, since_ms: i64) -> Result<Vec<CodexThreadMetadata>> {
    let name = path.to_str().context("Snapshot path is not UTF-8")?;
    // Windows extended paths use a different URI spelling. Refuse them until
    // this reader has been qualified against SQLite's Windows VFS.
    ensure!(
        cfg!(unix) && path.is_absolute(),
        "Unsupported snapshot path"
    );
    ensure!(
        std::fs::canonicalize(path)? == path,
        "Snapshot path is redirected"
    );
    ensure!(std::fs::metadata(path)?.is_file(), "Snapshot is not a file");
    let mut uri = String::from("file:");
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"/._-".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            use std::fmt::Write;
            write!(uri, "%{byte:02X}")?;
        }
    }
    // The owner supplies a closed/checkpointed copy, so reading requires no
    // lock, journal, WAL, or SHM writes in a provider directory.
    uri.push_str("?mode=ro&immutable=1");
    let db = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.pragma_update(None, "trusted_schema", false)?;
    let modern: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='index'
         AND tbl_name='threads' AND name='idx_threads_updated_at_ms')",
        [],
        |r| r.get(0),
    )?;
    let (column, index, since, multiplier) = if modern {
        ("updated_at_ms", "idx_threads_updated_at_ms", since_ms, 1)
    } else {
        (
            "updated_at",
            "idx_threads_updated_at",
            since_ms.saturating_add(999).div_euclid(1000),
            1000,
        )
    };
    // Limit before filtering, so a snapshot full of background threads still
    // reads at most 500 rows. Check that SQLite can use the requested ordering.
    let sql = format!(
        "SELECT cwd, stamp FROM (
            SELECT CASE WHEN length(cwd) BETWEEN 1 AND 4096 THEN cwd END AS cwd,
                   {column} AS stamp, source
            FROM threads INDEXED BY {index}
            WHERE {column}>=?1 ORDER BY {column} DESC, id DESC LIMIT {SCAN_LIMIT}
         ) WHERE cwd IS NOT NULL AND source IN ('cli','vscode','\"cli\"','\"vscode\"')"
    );
    let mut plan = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let details = plan
        .query_map([since], |r| r.get::<_, String>(3))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(
        details
            .iter()
            .any(|line| line.starts_with("SEARCH threads "))
            && !details.iter().any(|line| line.contains("TEMP B-TREE")),
        "Snapshot does not have a compatible thread activity index"
    );
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt.query_map([since], |row| {
        let time: i64 = row.get(1)?;
        Ok(CodexThreadMetadata {
            cwd: row.get(0)?,
            updated_ms: time.saturating_mul(multiplier),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl crate::Store {
    /// Check only the bounded set of candidate roots using the unique root index.
    pub fn registered_suggestion_roots(&self, candidates: &[String]) -> Result<Vec<String>> {
        ensure!(
            candidates.len() <= SCAN_LIMIT as usize,
            "Too many candidate roots"
        );
        let mut stmt = self
            .0
            .prepare_cached("SELECT root FROM projects WHERE root=?1")?;
        let mut found = Vec::new();
        for candidate in candidates {
            if stmt.exists([candidate])? {
                found.push(candidate.clone());
            }
        }
        Ok(found)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn reads_only_recent_interactive_metadata_and_keeps_the_copy_unchanged() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().canonicalize()?.join("synthetic#threads.sqlite");
        let db = Connection::open(&file)?;
        db.execute_batch(
            r#"CREATE TABLE threads (id TEXT PRIMARY KEY,cwd TEXT,source TEXT,updated_at INTEGER,
              updated_at_ms INTEGER,rollout_path TEXT);
             CREATE INDEX idx_threads_updated_at_ms ON threads(updated_at_ms DESC,id DESC);
             INSERT INTO threads VALUES
               ('1','/new','cli',200,200000,'private transcript'),
               ('2','/old','vscode',100,100000,'not read'),
               ('3','/excluded','exec',999,999000,'not read'),
               ('4','/another','"vscode"',199,199000,'not read');"#,
        )?;
        drop(db);
        let before = std::fs::read(&file)?;
        let rows = codex_thread_metadata(&file, 150_000)?;
        assert_eq!(
            rows.iter()
                .map(|r| (r.cwd.as_str(), r.updated_ms))
                .collect::<Vec<_>>(),
            [("/new", 200_000), ("/another", 199_000)]
        );
        assert_eq!(std::fs::read(&file)?, before);
        assert_eq!(std::fs::read_dir(temp.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn legacy_index_caps_rows_before_filtering_and_is_required() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().canonicalize()?.join("threads.sqlite");
        let db = Connection::open(&file)?;
        db.execute_batch(
            "CREATE TABLE threads (id TEXT PRIMARY KEY,cwd TEXT,source TEXT,updated_at INTEGER);
             CREATE INDEX idx_threads_updated_at ON threads(updated_at DESC,id DESC);
             INSERT INTO threads VALUES('visible','/visible','cli',1);
             WITH RECURSIVE n(i) AS (VALUES (2) UNION ALL SELECT i+1 FROM n WHERE i<501)
             INSERT INTO threads SELECT i,'/ignored','exec',i FROM n;",
        )?;
        assert!(codex_thread_metadata(&file, 0)?.is_empty());
        db.execute("DELETE FROM threads WHERE source='exec'", [])?;
        assert_eq!(codex_thread_metadata(&file, 1000)?[0].updated_ms, 1000);
        assert!(codex_thread_metadata(&file, 1001)?.is_empty());
        db.execute("DROP INDEX idx_threads_updated_at", [])?;
        assert!(codex_thread_metadata(&file, 0).is_err());
        Ok(())
    }
}
