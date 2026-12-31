use super::*;
use pilsner_domain::hub_outcome::{OutcomeReport, OutcomeTarget, PendingOutcome, WorkflowKind};

const TTL_MS: i64 = 24 * 60 * 60 * 1000;
const SCOPE: &str = "t.enabled=TRUE AND t.active_revision=r.trigger_revision
    AND w.revoked_ms IS NULL AND r.workspace IN (SELECT value FROM json_each(w.workspaces))";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReconcileOutcome {
    pub delivery_id: Uuid,
    pub expected_attempts: i64,
    pub action: ReplyReconciliation,
}

pub(super) fn bind(
    tx: &Transaction<'_>,
    run: &str,
    experiment: bool,
    output: Option<&Value>,
    now: i64,
) -> Result<()> {
    let (kind, field) = if experiment {
        (WorkflowKind::Research, "experimentRunId")
    } else {
        (WorkflowKind::Swarm, "swarmRunId")
    };
    let Some(local) = output
        .and_then(|output| output.get(field))
        .and_then(Value::as_str)
        .filter(|local| kind.valid_local_run(local))
    else {
        return Ok(());
    };
    tx.execute(
        "INSERT INTO workflow_outcomes(run_id,local_run_id,kind,expires_ms,delivery_id)
         VALUES(?1,?2,?3,?4,?5)",
        params![run, local, kind.as_str(), now.saturating_add(TTL_MS), id()],
    )?;
    Ok(())
}

fn kind(value: &str) -> Result<WorkflowKind> {
    match value {
        "research" => Ok(WorkflowKind::Research),
        "swarm" => Ok(WorkflowKind::Swarm),
        _ => Err(Fault::Internal),
    }
}

impl Store {
    pub(crate) fn pending_workflow_outcomes(
        &self,
        worker: &str,
        auth: &str,
        after: Option<Uuid>,
        now: i64,
    ) -> Result<Vec<PendingOutcome>> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let (org, _) = worker_grant(&tx, worker, auth)?;
        let rows = tx.query(
            &format!(
                "SELECT r.id,f.kind,f.local_run_id,r.workspace,r.trigger_name,r.trigger_revision,v.compiled FROM workflow_outcomes f
             JOIN runs r ON r.id=f.run_id JOIN triggers t ON t.org=r.org AND t.name=r.trigger_name
             JOIN workers w ON w.id=r.worker AND w.org=r.org
             JOIN trigger_revisions v ON v.org=r.org AND v.name=r.trigger_name AND v.version=r.trigger_revision
             WHERE r.org=?1 AND r.worker=?2 AND r.id>?3 AND f.expires_ms>?4
               AND f.outcome IS NULL AND {SCOPE} ORDER BY r.id LIMIT 24"
            ),
            params![
                org,
                worker,
                after.map(|id| id.to_string()).unwrap_or_default(),
                now
            ],
            |r| {
                Ok((
                    r.get::<String>(0)?,
                    r.get::<String>(1)?,
                    r.get::<String>(2)?,
                    r.get::<String>(3)?,
                    r.get::<String>(4)?,
                    r.get::<i64>(5)?,
                    r.get::<String>(6)?,
                ))
            },
        )?;
        tx.commit()?;
        rows.into_iter()
            .map(
                |(run, value, local_run_id, workspace, trigger, revision, compiled)| {
                    let kind = kind(&value)?;
                    let spec = serde_json::from_str::<Trigger>(&compiled)?.run;
                    let target = match kind {
                        WorkflowKind::Research => OutcomeTarget::Research(
                            spec.experiment_schedule.ok_or(Fault::Internal)?,
                        ),
                        WorkflowKind::Swarm => {
                            OutcomeTarget::Swarm(spec.swarm_schedule.ok_or(Fault::Internal)?)
                        }
                    };
                    Ok(PendingOutcome {
                        run_id: Uuid::parse_str(&run).map_err(|_| Fault::Internal)?,
                        kind,
                        local_run_id,
                        workspace,
                        trigger,
                        revision,
                        target,
                    })
                },
            )
            .collect()
    }

    pub(crate) fn record_workflow_outcome(
        &self,
        worker: &str,
        auth: &str,
        run: Uuid,
        report: OutcomeReport,
        now: i64,
    ) -> Result<()> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let (org, _) = worker_grant(&tx, worker, auth)?;
        let run = run.to_string();
        let (local, value, notify): (String, String, bool) = tx
            .query_row(
                &format!(
                    "SELECT f.local_run_id,f.kind,o.run_id IS NOT NULL FROM workflow_outcomes f
             JOIN runs r ON r.id=f.run_id JOIN triggers t ON t.org=r.org AND t.name=r.trigger_name
             JOIN workers w ON w.id=r.worker AND w.org=r.org
             LEFT JOIN reply_outbox o ON o.run_id=r.id AND o.org=r.org AND o.service='notification'
             WHERE r.org=?1 AND r.worker=?2 AND r.id=?3 AND f.expires_ms>?4 AND {SCOPE}"
                ),
                params![org, worker, run, now],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or(Fault::NotFound)?;
        let outcome = report.outcome.as_str();
        if report.local_run_id != local
            || !kind(&value)?.valid_local_run(&report.local_run_id)
            || (value == "swarm" && outcome == "discarded")
        {
            return Err(Fault::Invalid(
                "Workflow outcome does not match the accepted run".into(),
            ));
        }
        let state = notify.then_some("ready");
        if tx.execute(
            "UPDATE workflow_outcomes SET outcome=?2,reported_ms=?3,delivery_state=?4,due_ms=?3
             WHERE run_id=?1 AND outcome IS NULL",
            params![run, outcome, now, state],
        )? == 0
        {
            let saved: String = tx.query_row(
                "SELECT outcome FROM workflow_outcomes WHERE run_id=?1",
                params![run],
                |r| r.get(0),
            )?;
            if saved != outcome {
                return Err(Fault::Conflict(
                    "Workflow outcome is already recorded".into(),
                ));
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn claim_workflow_outcome(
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
                    "SELECT f.run_id,f.delivery_id,f.outcome,f.attempts FROM workflow_outcomes f
             JOIN reply_outbox o ON o.run_id=f.run_id AND o.service='notification'
             JOIN runs r ON r.id=f.run_id AND r.org=o.org
             JOIN triggers t ON t.org=r.org AND t.name=r.trigger_name
             JOIN workers w ON w.id=r.worker AND w.org=r.org
             WHERE o.org=?1 AND o.connection=?2 AND f.due_ms<=?3 AND f.expires_ms>?3
               AND f.delivery_state='ready' AND {SCOPE} ORDER BY f.due_ms,f.run_id LIMIT 1"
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
            "UPDATE workflow_outcomes SET delivery_state='sending',generation=?2,due_ms=?3,attempts=attempts+1
             WHERE run_id=?1 AND delivery_state='ready' AND attempts=?4 AND due_ms<=?5",
            params![run_id,generation,now.saturating_add(crate::replies::CLAIM_MS),attempts,now],
        )? != 1 {
            return Ok(None);
        }
        tx.commit()?;
        Ok(Some(Delivery {
            run_id,
            reply_id: Some(delivery_id),
            body: None,
            generation,
            target: ReplyTarget::WorkflowOutcome,
            status,
            attempts: attempts + 1,
            has_agent: false,
        }))
    }

    pub(crate) fn can_send_workflow_outcome(&self, job: &Delivery, now: i64) -> Result<bool> {
        let db = self.lock()?;
        if !notification_allowed(&db, &job.run_id, None)? {
            return Ok(false);
        }
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM workflow_outcomes
             WHERE run_id=?1 AND delivery_state='sending' AND generation=?2 AND expires_ms>?3)",
            params![job.run_id, job.generation, now],
            |r| r.get(0),
        )?)
    }

    pub(crate) fn reconcile_workflow_outcome(
        &self,
        org: &str,
        auth: &str,
        run: Uuid,
        input: ReconcileOutcome,
        now: i64,
    ) -> Result<()> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        self.require_scopes(&tx, org, auth, &["activity", "dispatch"])?;
        let run = run.to_string();
        let delivery = input.delivery_id.to_string();
        let current: Option<(Option<String>, Option<String>, i64, i64)> = tx
            .query_row(
                "SELECT f.outcome,f.delivery_state,f.attempts,f.expires_ms
             FROM workflow_outcomes f JOIN runs r ON r.id=f.run_id
             WHERE r.org=?1 AND r.id=?2 AND f.delivery_id=?3",
                params![org, run, delivery],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let changed = || {
            Fault::Conflict(
                "The outcome notification changed. Reload the run and check its current status."
                    .into(),
            )
        };
        let (outcome, state, attempts, expires) = current.ok_or(Fault::NotFound)?;
        if outcome.is_none()
            || state.as_deref() != Some("uncertain")
            || attempts != input.expected_attempts
        {
            return Err(changed());
        }
        let (next, reason) = match input.action {
            ReplyReconciliation::Delivered => ("sent", "outcome_notification_reconciled_delivered"),
            ReplyReconciliation::Retry => {
                if attempts >= crate::replies::ATTEMPTS {
                    return Err(Fault::Conflict(
                        "The outcome notification has reached its delivery attempt limit.".into(),
                    ));
                }
                if now >= expires || !notification_allowed(&tx, &run, None)? {
                    return Err(Fault::Conflict(
                        "This outcome notification is no longer eligible for delivery.".into(),
                    ));
                }
                ("ready", "outcome_notification_reconciled_retry")
            }
        };
        if tx.execute(
            "UPDATE workflow_outcomes SET delivery_state=?3,due_ms=?4,generation=NULL
             WHERE run_id=?1 AND delivery_id=?2 AND delivery_state='uncertain' AND attempts=?5",
            params![run, delivery, next, now, attempts],
        )? != 1
        {
            return Err(changed());
        }
        audit(
            &tx,
            org,
            reason,
            &format!("{run}:{delivery}:{attempts}"),
            now,
        )?;
        tx.commit()?;
        Ok(())
    }
}

pub(super) fn finish(conn: &Connection, job: &Delivery, state: &str, due: i64) -> Result<()> {
    conn.execute(
        "UPDATE workflow_outcomes SET delivery_state=?3,due_ms=?4,generation=NULL
         WHERE run_id=?1 AND generation=?2 AND delivery_state='sending'",
        params![job.run_id, job.generation, state, due],
    )?;
    Ok(())
}

pub(super) fn expire(conn: &Connection, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE workflow_outcomes SET delivery_state='uncertain',generation=NULL
         WHERE delivery_state='sending' AND due_ms<=?1",
        params![now],
    )?;
    conn.execute(
        "UPDATE workflow_outcomes SET delivery_state='failed'
         WHERE delivery_state='ready' AND expires_ms<=?1",
        params![now],
    )?;
    Ok(())
}
