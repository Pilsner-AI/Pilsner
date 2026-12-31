use super::*;
use pilsner_domain::hub_outcome::{NoticeReport, WorkflowNotice};

const ELIGIBLE: &str = "t.enabled=TRUE AND t.active_revision=r.trigger_revision
  AND w.revoked_ms IS NULL AND r.workspace IN (SELECT value FROM json_each(w.workspaces))";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReconcileNotice {
    pub kind: WorkflowNotice,
    pub delivery_id: Uuid,
    pub expected_attempts: i64,
    pub action: ReplyReconciliation,
}

pub(super) fn retry_allowed(
    db: &Connection,
    run: &str,
    kind: &str,
    attempts: i64,
    expires: i64,
    terminal: bool,
    now: i64,
) -> Result<bool> {
    Ok(attempts < crate::replies::ATTEMPTS
        && now < expires
        && !(terminal && kind == WorkflowNotice::ReviewNeeded.as_str())
        && notification_allowed(db, run, None)?)
}

impl Store {
    pub(crate) fn record_workflow_notice(
        &self,
        worker: &str,
        auth: &str,
        run: Uuid,
        report: NoticeReport,
        now: i64,
    ) -> Result<()> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let (org, _) = worker_grant(&tx, worker, auth)?;
        let run = run.to_string();
        let (receipt, compiled, terminal): (String, String, bool) = tx.query_row(
            &format!("SELECT f.local_run_id,v.compiled,f.outcome IS NOT NULL
             FROM workflow_outcomes f JOIN runs r ON r.id=f.run_id
             JOIN workers w ON w.id=r.worker AND w.org=r.org
             JOIN triggers t ON t.org=r.org AND t.name=r.trigger_name
             JOIN trigger_revisions v ON v.org=r.org AND v.name=r.trigger_name AND v.version=r.trigger_revision
             WHERE r.id=?1 AND r.org=?2 AND r.worker=?3 AND f.expires_ms>?4 AND {ELIGIBLE}"),
            params![run,org,worker,now], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
        ).optional()?.ok_or(Fault::NotFound)?;
        if receipt != report.local_run_id {
            return Err(Fault::Invalid(
                "Workflow notice does not match the admitted run".into(),
            ));
        }
        let spec = serde_json::from_str::<Trigger>(&compiled)?.run;
        if spec.notify.is_some()
            && spec.notify_events.contains(&report.notice)
            && !(terminal && report.notice == WorkflowNotice::ReviewNeeded)
        {
            tx.execute(
                "INSERT INTO workflow_notices(run_id,kind,delivery_id,state,due_ms)
                 VALUES(?1,?2,?3,'ready',?4) ON CONFLICT(run_id,kind) DO NOTHING",
                params![run, report.notice.as_str(), id(), now],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn claim_workflow_notice(
        &self,
        org: &str,
        connection: &str,
        now: i64,
    ) -> Result<Option<Delivery>> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let entry: Option<(String, String, String, i64)> = tx
            .query_row(
                &format!(
                    "SELECT n.run_id,n.delivery_id,n.kind,n.attempts FROM workflow_notices n
             JOIN workflow_outcomes f ON f.run_id=n.run_id
             JOIN reply_outbox o ON o.run_id=n.run_id AND o.service='notification'
             JOIN runs r ON r.id=f.run_id AND r.org=o.org
             JOIN triggers t ON t.org=r.org AND t.name=r.trigger_name
             JOIN workers w ON w.id=r.worker AND w.org=r.org
             WHERE o.org=?1 AND o.connection=?2 AND n.due_ms<=?3 AND f.expires_ms>?3
               AND n.state='ready' AND (n.kind<>'review_needed' OR f.outcome IS NULL)
               AND {ELIGIBLE} ORDER BY n.due_ms,n.delivery_id LIMIT 1"
                ),
                params![org, connection, now],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((run_id, delivery_id, status, attempts)) = entry else {
            tx.commit()?;
            return Ok(None);
        };
        let generation = id();
        if tx.execute(
            "UPDATE workflow_notices SET state='sending',generation=?2,due_ms=?3,attempts=attempts+1
             WHERE delivery_id=?1 AND state='ready' AND attempts=?4 AND due_ms<=?5",
            params![delivery_id,generation,now.saturating_add(crate::replies::CLAIM_MS),attempts,now],
        )? != 1 {
            return Ok(None);
        }
        tx.commit()?;
        Ok(Some(Delivery {
            run_id,
            reply_id: Some(delivery_id),
            body: None,
            generation,
            target: ReplyTarget::WorkflowNotice,
            status,
            attempts: attempts + 1,
            has_agent: false,
        }))
    }

    pub(crate) fn reconcile_workflow_notice(
        &self,
        org: &str,
        auth: &str,
        run: Uuid,
        input: ReconcileNotice,
        now: i64,
    ) -> Result<()> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        self.require_scopes(&tx, org, auth, &["activity", "dispatch"])?;
        let run = run.to_string();
        let delivery = input.delivery_id.to_string();
        let kind = input.kind.as_str();
        let (state, attempts, expires, terminal): (String, i64, i64, bool) = tx
            .query_row(
                "SELECT n.state,n.attempts,f.expires_ms,f.outcome IS NOT NULL
                 FROM workflow_notices n JOIN workflow_outcomes f ON f.run_id=n.run_id
                 JOIN runs r ON r.id=n.run_id
                 WHERE r.org=?1 AND r.id=?2 AND n.delivery_id=?3 AND n.kind=?4",
                params![org, run, delivery, kind],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .ok_or(Fault::NotFound)?;
        let changed = || {
            Fault::Conflict(
                "The workflow notice changed. Reload the run and check its current status.".into(),
            )
        };
        if state != "uncertain" || attempts != input.expected_attempts {
            return Err(changed());
        }
        let (next, reason) = match input.action {
            ReplyReconciliation::Delivered => ("sent", "workflow_notice_reconciled_delivered"),
            ReplyReconciliation::Retry => {
                if !retry_allowed(&tx, &run, kind, attempts, expires, terminal, now)? {
                    return Err(Fault::Conflict(
                        "This workflow notice is no longer eligible for delivery.".into(),
                    ));
                }
                ("ready", "workflow_notice_reconciled_retry")
            }
        };
        if tx.execute(
            "UPDATE workflow_notices SET state=?5,due_ms=?6,generation=NULL
             WHERE run_id=?1 AND delivery_id=?2 AND kind=?3 AND state='uncertain' AND attempts=?4",
            params![run, delivery, kind, attempts, next, now],
        )? != 1
        {
            return Err(changed());
        }
        audit(
            &tx,
            org,
            reason,
            &format!("{run}:{delivery}:{kind}:{attempts}"),
            now,
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn can_send_workflow_notice(&self, job: &Delivery, now: i64) -> Result<bool> {
        let db = self.lock()?;
        if !notification_allowed(&db, &job.run_id, None)? {
            return Ok(false);
        }
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM workflow_notices n JOIN workflow_outcomes f ON f.run_id=n.run_id
             WHERE n.delivery_id=?1 AND n.state='sending' AND n.generation=?2 AND f.expires_ms>?3
             AND (n.kind<>'review_needed' OR f.outcome IS NULL))",
            params![job.reply_id,job.generation,now], |r|r.get(0),
        )?)
    }
}

pub(super) fn finish(db: &Connection, job: &Delivery, state: &str, due: i64) -> Result<()> {
    db.execute(
        "UPDATE workflow_notices SET state=?3,due_ms=?4,generation=NULL
         WHERE delivery_id=?1 AND generation=?2 AND state='sending'",
        params![job.reply_id, job.generation, state, due],
    )?;
    Ok(())
}

pub(super) fn expire(db: &Connection, now: i64) -> Result<()> {
    db.execute(
        "UPDATE workflow_notices SET state='uncertain',generation=NULL
         WHERE state='sending' AND due_ms<=?1",
        params![now],
    )?;
    db.execute("UPDATE workflow_notices SET state='failed' WHERE state='ready' AND EXISTS(
         SELECT 1 FROM workflow_outcomes f WHERE f.run_id=workflow_notices.run_id
         AND (f.expires_ms<=?1 OR (workflow_notices.kind='review_needed' AND f.outcome IS NOT NULL)))",
         params![now])?;
    Ok(())
}
