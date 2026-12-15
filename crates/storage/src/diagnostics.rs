//! Read-only operational counts. No prompt, credential or workspace data.
use super::*;
use serde_json::json;

impl Store {
    pub fn diagnostics(path: &Path) -> Result<Value> {
        let mut db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_secs(2))?;
        let tx = db.transaction()?;
        let read = |sql: &str| tx.query_row(sql, [], |row| row.get::<_, i64>(0));
        let queue = tx.query_row(
            "SELECT count(*) FILTER(WHERE dispatch='pending' AND held=0),
                    count(*) FILTER(WHERE dispatch='pending' AND held=1),
                    count(*) FILTER(WHERE dispatch='started'),
                    count(*) FILTER(WHERE dispatch='steering'),
                    count(*) FILTER(WHERE dispatch='imported') FROM queue",
            [],
            |r| {
                Ok([
                    r.get::<_, i64>(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                ])
            },
        )?;
        Ok(json!({
            "schemaVersion":read("PRAGMA user_version")?,
            "minimumReader":read("SELECT min_reader FROM host")?,
            "databaseBytes":read("PRAGMA page_count")? * read("PRAGMA page_size")?,
            "freePages":read("PRAGMA freelist_count")?,
            "workspaces":read("SELECT count(*) FROM workspaces WHERE archived=0")?,
            "agents":read("SELECT count(*) FROM agents WHERE archived=0 AND internal=0")?,
            "runningAgents":read("SELECT count(*) FROM agents WHERE status='running'")?,
            "prompts":{"pending":queue[0],"held":queue[1],"started":queue[2],
                       "steering":queue[3],"imported":queue[4]},
            "rewinds":{"pending":read("SELECT count(*) FROM rewinds WHERE status='pending'")?,
                       "needsReview":read("SELECT count(*) FROM rewinds WHERE status='unknown'")?},
            "reservedWorktrees":read("SELECT count(*) FROM operations WHERE kind='workspace' AND phase='reserved'")?
        }))
    }
}
