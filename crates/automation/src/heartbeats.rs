//! A prompt-free view of heartbeat schedules and guarded removal.
use super::*;
use rusqlite::{OpenFlags, Row};

const ACTIVE: &str = "enabled=1 AND next_at IS NOT NULL AND paused_at IS NULL
    AND heartbeat_agent IS NOT NULL
    AND (expires_at IS NULL OR expires_at>?1)
    AND (max_runs IS NULL OR run_count<max_runs)";
const LEGACY_LIMITS: &str = "AND paused_at IS NULL AND (expires_at IS NULL OR expires_at>?1)
    AND (max_runs IS NULL OR run_count<max_runs)";
const LEGACY_ACTIVE: &str = "enabled=1 AND next_at IS NOT NULL
    AND json_extract(spec,'$.target.kind')='agent'";
const TARGET_AND_NAME: &str = "json_extract(spec,'$.target.id'),json_extract(spec,'$.name')";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BackgroundHeartbeat {
    pub id: String,
    pub agent: String,
    pub name: String,
    pub created_at: i64,
    generation: i64,
}

fn heartbeat(row: &Row<'_>) -> rusqlite::Result<BackgroundHeartbeat> {
    Ok(BackgroundHeartbeat {
        id: row.get(0)?,
        agent: row.get(1)?,
        name: row.get(2)?,
        created_at: row.get(3)?,
        generation: row.get(4)?,
    })
}

fn present(path: &Path, valid: impl FnOnce(&fs::Metadata) -> bool) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(metadata) => {
            ensure!(valid(&metadata), "invalid automation state path");
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

impl Store {
    /// Read only the metadata needed for the background list, without creating or upgrading state.
    pub fn active_heartbeats(home: &Path, now: i64) -> Result<Vec<BackgroundHeartbeat>> {
        let dir = home.join("automation");
        let path = dir.join("schedules.db");
        if !present(&dir, fs::Metadata::is_dir)? || !present(&path, fs::Metadata::is_file)? {
            return Ok(Vec::new());
        }
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_millis(250))?;
        db.pragma_update(None, "trusted_schema", false)?;
        let tx = db.unchecked_transaction()?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let query = match version {
            0 => return Ok(Vec::new()),
            1..=2 => format!(
                "SELECT id,{TARGET_AND_NAME},coalesce(last_attempt_at,0),0 FROM schedules
                 WHERE {LEGACY_ACTIVE} ORDER BY 4,id LIMIT ?2"
            ),
            3..=4 => format!(
                "SELECT id,{TARGET_AND_NAME},created_at,0 FROM schedules
                 WHERE {LEGACY_ACTIVE} {LEGACY_LIMITS} ORDER BY 4,id LIMIT ?2"
            ),
            5..=SCHEMA_VERSION => format!(
                "SELECT id,heartbeat_agent,heartbeat_name,created_at,heartbeat_generation
                 FROM schedules INDEXED BY active_heartbeat_directory
                 WHERE {ACTIVE} ORDER BY created_at,id LIMIT ?2"
            ),
            _ => anyhow::bail!("automation database requires a newer version"),
        };
        let mut stmt = tx.prepare(&query)?;
        Ok(stmt
            .query_map(params![now, MAX_JOBS], heartbeat)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Active and paused agent schedules for the automatic chat track. Never
    /// copy the saved prompt into this projection; the legacy summary schema
    /// requires a nonempty string and the track treats whitespace as unnamed.
    pub fn heartbeat_summaries(&self, now: i64) -> Result<Vec<Schedule>> {
        let mut statement = self.db.prepare(
            "SELECT id, json_object('name',heartbeat_name,'prompt',' ',
                    'target',json_object('kind','agent','id',heartbeat_agent),
                    'trigger',json_extract(spec,'$.trigger')),
                    enabled,next_at,last_run,last_status,last_attempt_at,created_at,updated_at,
                    paused_at,run_count,max_runs,expires_at
             FROM schedules WHERE heartbeat_agent IS NOT NULL
                AND (expires_at IS NULL OR expires_at>?1)
                AND (max_runs IS NULL OR run_count<max_runs)
             ORDER BY created_at,id LIMIT ?2",
        )?;
        let mut rows = statement.query(params![now, MAX_JOBS])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            result.push(decode(row)?);
        }
        Ok(result)
    }

    /// Stop precisely the active heartbeat the caller observed, after rechecking authorization.
    pub fn stop_active_heartbeat(
        &mut self,
        expected: &BackgroundHeartbeat,
        now: i64,
        authorize: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let _dispatch = self.lock("dispatch.lock")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = tx
            .query_row(
                &format!(
                    "SELECT id,heartbeat_agent,heartbeat_name,created_at,heartbeat_generation FROM schedules
                      WHERE {ACTIVE} AND id=?2"
                ),
                params![now, expected.id],
                heartbeat,
            )
            .optional()?;
        ensure!(
            current.as_ref() == Some(expected),
            "heartbeat is no longer active or has changed"
        );
        authorize()?;
        // Retain creation and edit receipts, just like the legacy removal path.
        ensure!(
            tx.execute("DELETE FROM schedules WHERE id=?1", [&expected.id])? == 1,
            "heartbeat is no longer active or has changed"
        );
        tx.commit()?;
        Ok(())
    }
}
