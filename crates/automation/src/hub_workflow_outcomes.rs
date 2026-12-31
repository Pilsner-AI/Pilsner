//! Receipt routing survives restarts, schedule deletion and Hub outages.
use super::*;

const WINDOW: i64 = 24 * 60 * 60;

pub struct HubWorkflowOutcome {
    pub invocation: String,
    pub run: Uuid,
    pub workspace: String,
    pub local_run: String,
    pub notices_ack: i64,
}

pub(super) struct Admission<'a> {
    pub invocation: &'a str,
    pub origin: &'a str,
    pub worker: Uuid,
    pub run: Uuid,
    pub workspace: &'a str,
}

pub(super) fn track(db: &Connection, target: Admission<'_>, now: i64) -> Result<()> {
    db.execute(
        "DELETE FROM hub_workflow_outcomes WHERE expires_at<=?1",
        [now],
    )?;
    db.execute(
        "INSERT INTO hub_workflow_outcomes(invocation,origin,worker,run,workspace,expires_at)
         VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(invocation) DO NOTHING",
        params![
            target.invocation,
            target.origin,
            target.worker.to_string(),
            target.run.to_string(),
            target.workspace,
            now.saturating_add(WINDOW)
        ],
    )?;
    Ok(())
}

pub(super) fn accepted(db: &Connection, invocation: &str, local_run: &str, now: i64) -> Result<()> {
    db.execute(
        "UPDATE hub_workflow_outcomes SET local_run=?2,expires_at=?3
         WHERE invocation=?1 AND local_run IS NULL",
        params![invocation, local_run, now.saturating_add(WINDOW)],
    )?;
    Ok(())
}

impl Store {
    /// Read the existing journal without creating or migrating an idle home.
    pub fn hub_workflow_outcomes(
        home: &Path,
        origin: &str,
        worker: Uuid,
        after: &str,
        now: i64,
    ) -> Result<Vec<HubWorkflowOutcome>> {
        let dir = home.join("automation");
        let path = dir.join("schedules.db");
        if !dir.symlink_metadata().is_ok_and(|meta| meta.is_dir())
            || !path.symlink_metadata().is_ok_and(|meta| meta.is_file())
        {
            return Ok(vec![]);
        }
        let db = Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        let version = db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?;
        // An idle host may still have schema 9. Its pending outcomes remain
        // readable; the first acknowledgement opens and migrates the ledger.
        let notices_ack = match version {
            9 => "0",
            SCHEMA_VERSION => "notices_ack",
            _ => return Ok(vec![]),
        };
        let mut query = db.prepare(&format!(
            "SELECT invocation,run,workspace,local_run,{notices_ack} FROM hub_workflow_outcomes
             WHERE origin=?1 AND worker=?2 AND invocation>?3 AND expires_at>?4 AND local_run IS NOT NULL
             ORDER BY invocation LIMIT 24",
        ))?;
        query
            .query_map(params![origin, worker.to_string(), after, now], |row| {
                Ok((
                    row.get(0)?,
                    row.get::<_, String>(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?
            .map(|row| {
                let (invocation, run, workspace, local_run, notices_ack) = row?;
                Ok(HubWorkflowOutcome {
                    invocation,
                    run: Uuid::parse_str(&run)?,
                    workspace,
                    local_run,
                    notices_ack,
                })
            })
            .collect()
    }

    pub fn finish_hub_workflow(&self, invocation: &str) -> Result<()> {
        self.db.execute(
            "DELETE FROM hub_workflow_outcomes WHERE invocation=?1",
            [invocation],
        )?;
        Ok(())
    }

    pub fn acknowledge_hub_notice(&self, invocation: &str, bit: i64) -> Result<()> {
        ensure!(matches!(bit, 1 | 2 | 4), "invalid Hub workflow notice bit");
        self.db.execute(
            "UPDATE hub_workflow_outcomes SET notices_ack=notices_ack | ?2 WHERE invocation=?1",
            params![invocation, bit],
        )?;
        Ok(())
    }
}
