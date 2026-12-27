use super::*;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkerInfo {
    id: String,
    name: String,
    workspaces: BTreeSet<String>,
    grant_revision: i64,
    last_seen_ms: Option<i64>,
}

impl Store {
    pub(crate) fn inspect_worker(&self, id: &str, auth: &str) -> Result<WorkerInfo> {
        let conn = self.lock()?;
        inspect(&conn, id, auth)
    }

    pub(crate) fn set_worker_permissions(
        &self,
        id: &str,
        auth: &str,
        expected: i64,
        workspaces: BTreeSet<String>,
        enrollment: Option<&str>,
    ) -> Result<WorkerInfo> {
        if workspaces.is_empty() != enrollment.is_none()
            || workspaces.len() > 100
            || workspaces
                .iter()
                .any(|w| w.trim().is_empty() || !model::valid_workspace(w))
        {
            return Err(Fault::Invalid("invalid workspace grant".into()));
        }
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let mut worker = inspect(&tx, id, auth)?;
        if expected != worker.grant_revision {
            return Err(Fault::Conflict("permission revision changed".into()));
        }
        let org: String =
            tx.query_row("SELECT org FROM workers WHERE id=?1", params![id], |r| {
                r.get(0)
            })?;
        let now = now_ms();
        if let Some(grant) = enrollment
            && Self::consume_enrollment(&tx, grant, now)? != org
        {
            return Err(Fault::Forbidden);
        }
        if worker.workspaces != workspaces {
            let revision = expected.checked_add(1).ok_or(Fault::Internal)?;
            let encoded = serde_json::to_string(&workspaces)?;
            tx.execute(
                "UPDATE workers SET workspaces=?2 WHERE id=?1",
                params![id, encoded],
            )?;
            tx.execute(
                "INSERT INTO worker_grant_revisions(worker,revision) VALUES(?1,?2)
                 ON CONFLICT(worker) DO UPDATE SET revision=excluded.revision",
                params![id, revision],
            )?;
            // A past capability announcement isn't evidence that the new connector is online.
            tx.execute(
                "DELETE FROM project_worker_presence WHERE worker=?1",
                params![id],
            )?;
            // A renewed grant does not revive sessions from the withdrawn workspace.
            tx.execute(
                "UPDATE runs SET session_available=FALSE WHERE worker=?1 AND session_available=TRUE
                 AND workspace NOT IN (SELECT value FROM json_each(?2))",
                params![id, encoded],
            )?;
            tx.execute(
                "UPDATE runs SET state='interrupted',status_changed_ms=?3,details='workspace grant removed',
                   lease_verifier=NULL,lease_until_ms=NULL
                 WHERE ((worker=?1 AND workspace NOT IN (SELECT value FROM json_each(?2)))
                       OR id IN (SELECT run_id FROM project_run_steps WHERE worker=?1
                          AND state IN ('active','waiting') AND workspace NOT IN (SELECT value FROM json_each(?2)))
                       OR id IN (SELECT s.run_id FROM project_step_candidates c
                          JOIN project_run_steps s ON s.job_id=c.job_id WHERE c.worker=?1
                          AND s.state='waiting' AND c.workspace NOT IN (SELECT value FROM json_each(?2))))
                   AND state IN ('queued','leased','running')", params![id,encoded,now])?;
            sequence::close_stopped(&tx)?;
            idle::prune(&tx)?;
            audit(&tx, &org, "worker_permissions_changed", id, now)?;
            worker.grant_revision = revision;
            worker.workspaces = workspaces;
        }
        tx.commit()?;
        Ok(worker)
    }
}

fn inspect(conn: &Connection, id: &str, auth: &str) -> Result<WorkerInfo> {
    if auth.len() != 64 {
        return Err(Fault::Unauthorized);
    }
    let (name, spaces, proof, last_seen_ms, grant_revision) = conn
        .query_row(
            "SELECT w.name,w.workspaces,w.verifier,w.last_seen_ms,COALESCE(g.revision,0)
                 FROM workers w LEFT JOIN worker_grant_revisions g ON g.worker=w.id
                 WHERE w.id=?1 AND w.revoked_ms IS NULL",
            params![id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get::<String>(1)?,
                    row.get::<Vec<u8>>(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?
        .ok_or(Fault::Unauthorized)?;
    if !verify(&proof, auth) {
        return Err(Fault::Unauthorized);
    }
    Ok(WorkerInfo {
        id: id.to_owned(),
        name,
        workspaces: serde_json::from_str(&spaces)?,
        grant_revision,
        last_seen_ms,
    })
}

impl Store {
    pub(crate) fn revoke_self(&self, id: &str, auth: &str) -> Result<()> {
        if auth.len() != 64 {
            return Err(Fault::Unauthorized);
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let (org, proof): (String, Vec<u8>) = tx
            .query_row(
                "SELECT org,verifier FROM workers WHERE id=?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(Fault::Unauthorized)?;
        if !verify(&proof, auth) {
            return Err(Fault::Unauthorized);
        }
        revoke(&tx, &org, id, now_ms())?;
        tx.commit()?;
        Ok(())
    }
}

pub(super) fn revoke(tx: &Transaction<'_>, org: &str, worker: &str, now: i64) -> Result<bool> {
    if tx.execute(
        "UPDATE workers SET revoked_ms=?3 WHERE org=?1 AND id=?2 AND revoked_ms IS NULL",
        params![org, worker, now],
    )? == 0
    {
        return Ok(false);
    }
    // An in-flight job may already have taken effect, so keep it off other workers.
    tx.execute(
        "UPDATE runs SET session_available=FALSE WHERE org=?1 AND worker=?2 AND session_available=TRUE",
        params![org, worker],
    )?;
    tx.execute(
        "UPDATE runs SET state='interrupted',status_changed_ms=?2,details='worker revoked'
         WHERE (worker=?1 OR id IN (SELECT run_id FROM project_run_steps
            WHERE worker=?1 AND state IN ('active','waiting'))
            OR id IN (SELECT s.run_id FROM project_step_candidates c JOIN project_run_steps s
              ON s.job_id=c.job_id WHERE c.worker=?1 AND s.state='waiting'))
            AND state IN ('queued','leased','running')",
        params![worker, now],
    )?;
    sequence::close_stopped(tx)?;
    idle::prune(tx)?;
    audit(tx, org, "revoke_worker", worker, now)?;
    Ok(true)
}
