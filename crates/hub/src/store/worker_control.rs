use super::*;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkerInfo {
    id: String,
    name: String,
    workspaces: BTreeSet<String>,
    last_seen_ms: Option<i64>,
}

impl Store {
    pub(crate) fn inspect_worker(&self, id: &str, auth: &str) -> Result<WorkerInfo> {
        if auth.len() != 64 {
            return Err(Fault::Unauthorized);
        }
        let conn = self.lock()?;
        let (name, spaces, proof, last_seen_ms): (String, String, Vec<u8>, Option<i64>) = conn
            .query_row(
                "SELECT name,workspaces,verifier,last_seen_ms FROM workers
                 WHERE id=?1 AND revoked_ms IS NULL",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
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
            last_seen_ms,
        })
    }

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
        "UPDATE runs SET state='interrupted',status_changed_ms=?2,details='worker revoked'
         WHERE worker=?1 AND state IN ('queued','leased','running')",
        params![worker, now],
    )?;
    audit(tx, org, "revoke_worker", worker, now)?;
    Ok(true)
}
