//! Restart observes destination receipts only. It never rebuilds an actor or a grant.
use super::*;
use crate::experiment::{HUB_RECEIPT_PREFIX, valid_scheduled_research_id};
use crate::swarm_queue_id;
use pilsner_domain::experiment::{ExperimentDecision, ExperimentRunStatus as Status};

const EXPERIMENT_PREFIX: &str = "exprun_swarm_";

pub(super) fn hub_target_matches(
    db: &Connection,
    node: &SwarmNode,
    workspace: &str,
) -> Result<bool> {
    Ok(db
        .prepare_cached(
            "SELECT 1 FROM experiments WHERE id=?1 AND workspace_id=?2 AND topology='local'
           AND json_extract(target_host_id,'$')=?3
           AND json_extract(evaluator_json,'$.command')='pilsner:source-bytes'
           AND json_extract(budget_json,'$.providerBudgetCents')=0
           AND json_array_length(provider_allowlist_json)=0",
        )?
        .exists(params![node.experiment_id, workspace, node.host_id])?)
}

pub(super) fn hub_experiment_id(db: &Connection, attempt: &Attempt) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT json_extract(detail_json,'$.experimentRunId') FROM swarm_audit
         WHERE action='hub.measurement.bind' AND run_id=?1 AND actor_id=?2
           AND json_extract(detail_json,'$.attemptId')=?3",
            params![attempt.item.run_id, attempt.worker, attempt.item.id],
            |row| row.get(0),
        )
        .optional()?)
}

fn hub_receipt_matches(db: &Connection, task: &SwarmDispatch, id: &str) -> Result<bool> {
    Ok(hub_target_matches(db, &task.node, &task.workspace_id)?
        && db
            .prepare_cached(
                "SELECT 1 FROM experiment_runs r JOIN experiments e ON e.id=r.experiment_id
             JOIN swarm_audit b ON b.run_id=?1 AND b.action='hub.measurement.bind'
               AND json_extract(b.detail_json,'$.attemptId')=?2
               AND json_extract(b.detail_json,'$.experimentRunId')=r.id
             WHERE r.id=?3 AND r.experiment_id=?4 AND e.workspace_id=?5
               AND r.baseline_commit=e.baseline_commit AND r.spent_cents=0
               AND unixepoch(r.created_at,'subsec')>=unixepoch(b.at,'subsec')",
            )?
            .exists(params![
                task.attempt.run_id,
                task.attempt.id,
                id,
                task.node.experiment_id,
                task.workspace_id
            ])?)
}

impl Store {
    /// Reserve an exact, as-yet nonexistent Research receipt before launch.
    /// The immediate transaction makes the append-only audit reservation
    /// unique even when separate Store handles try to claim the same offer.
    pub fn bind_swarm_hub_measurement(
        &mut self,
        task: &SwarmDispatch,
        worker: &str,
        experiment_run_id: &str,
        now: &str,
    ) -> Result<()> {
        ensure!(
            valid_scheduled_research_id(experiment_run_id),
            "invalid scheduled Research receipt"
        );
        let tx = self.0.transaction_with_behavior(Immediate)?;
        let attempt = find_attempt(&tx, &task.attempt.id)?;
        let schedule = load(&tx, &attempt.item.run_id)?;
        running(&schedule)?;
        policy_revision(&schedule, task.policy_revision)?;
        check_worker(&attempt, worker)?;
        ensure!(
            worker.starts_with("swarmworker_"),
            "Hub measurement requires a host worker"
        );
        ensure!(
            epoch(&tx, now)? < schedule.deadline,
            "swarm wall-clock budget expired"
        );
        let frozen = dispatch(&tx, &schedule, attempt)?;
        ensure!(
            frozen == *task && frozen.reserved_cents == 0,
            "Hub measurement claim changed"
        );
        let offer = frozen
            .node
            .hub_measurement
            .as_ref()
            .context("no Hub measurement on this claim")?;
        validate_target(&tx, &frozen.workspace_id, &frozen.policy, &frozen.node)?;
        let before_expiry: bool = tx.query_row(
            "SELECT COALESCE(unixepoch(?1,'subsec') * 1000 < ?2,0)",
            params![now, offer.expires_ms],
            |row| row.get(0),
        )?;
        ensure!(before_expiry, "Hub measurement offer expired");
        ensure!(
            !tx.prepare_cached("SELECT 1 FROM experiment_runs WHERE id=?1")?
                .exists([experiment_run_id])?,
            "scheduled Research receipt already exists"
        );
        // Unique partial indexes atomically reserve the attempt, offer and receipt.
        audit(
            &tx,
            &schedule,
            "hub.measurement.bind",
            worker,
            json!({
                "attemptId":task.attempt.id, "experimentRunId":experiment_run_id,
                "workerId":offer.worker_id, "hubRunId":offer.run_id
            }),
            now,
        )
        .context("cannot reserve the Hub measurement offer, claim, or Research receipt")?;
        tx.commit()?;
        Ok(())
    }

    /// Losing permission or receiving a different terminal outcome does not
    /// confirm that the destination honored a stop.
    pub fn unconfirmed_paired_stop(&mut self, attempt: &str, worker: &str) -> Result<()> {
        self.0.execute(
            "UPDATE swarm_measurement_links SET stage='stopUnconfirmed'
             WHERE attempt_id=?1 AND worker_id=?2 AND stage='canceling'",
            params![attempt, worker],
        )?;
        Ok(())
    }

    /// Expired cancellations must not reconnect forever or imply a remote acknowledgment.
    pub fn expire_paired_stops(&mut self, now: &str) -> Result<()> {
        self.0.execute(
            "UPDATE swarm_measurement_links SET stage='stopUnconfirmed'
             WHERE stage='canceling' AND attempt_id IN
                (SELECT a.id FROM swarm_attempts a JOIN swarm_schedules s ON s.run_id=a.run_id
                 WHERE s.deadline_epoch <= unixepoch(?1))",
            [now],
        )?;
        Ok(())
    }

    pub fn paired_measurement_pin(&self, attempt: &str, worker: &str) -> Result<Option<String>> {
        self.paired_remote_pin(attempt, worker, "measurement")
    }

    /// The immutable expected identity, even if no destination receipt was observed.
    pub fn paired_hub_measurement_reservation(
        &self,
        attempt: &str,
        worker: &str,
    ) -> Result<Option<String>> {
        let item = find_attempt(&self.0, attempt)?;
        let schedule = load(&self.0, &item.item.run_id)?;
        ensure!(
            item.worker.as_deref() == Some(worker)
                && node(&schedule, &item.item.node_id)?.is_paired_hub_measurement(),
            "not the paired Hub measurement claim"
        );
        hub_experiment_id(&self.0, &item)
    }

    /// Settle a destination-reported Keep against the reserved and observed run.
    pub fn settle_paired_hub_measurement(
        &mut self,
        attempt_id: &str,
        expected_policy_revision: i64,
        worker_id: &str,
        remote_run_id: &str,
        kept_bytes: u64,
        now: &str,
    ) -> Result<SwarmRun> {
        ensure!(
            kept_bytes <= 9_007_199_254_740_991,
            "invalid source byte measurement"
        );
        self.finish_swarm_attempt_scoped(
            attempt_id,
            expected_policy_revision,
            worker_id,
            &SwarmAttemptResult {
                success: true,
                spent_cents: 0,
                failure_reason: None,
                summary: Some(format!(
                    "Paired Hub measurement {remote_run_id}: {kept_bytes} bytes (kept)"
                )),
                metrics: [("bytes".into(), i64::try_from(kept_bytes)?)].into(),
            },
            now,
            Some(PairedSettlement::HubMeasurement(remote_run_id)),
        )
    }

    pub(super) fn paired_remote_pin(
        &self,
        attempt: &str,
        worker: &str,
        placement: &str,
    ) -> Result<Option<String>> {
        Ok(self.0.query_row(
            "SELECT remote_run_id FROM swarm_measurement_links WHERE attempt_id=?1 AND worker_id=?2 AND placement=?3",
            params![attempt,worker,placement], |row| row.get(0),
        )?)
    }

    pub fn observe_paired_measurement(
        &mut self,
        attempt: &str,
        worker: &str,
        remote: Option<&str>,
        stage: &str,
    ) -> Result<()> {
        self.observe_paired_remote(attempt, worker, remote, stage, "measurement")
    }

    pub(super) fn observe_paired_remote(
        &mut self,
        attempt: &str,
        worker: &str,
        remote: Option<&str>,
        stage: &str,
        placement: &str,
    ) -> Result<()> {
        ensure!(
            matches!(stage, "running" | "review" | "unconfirmed" | "canceled"),
            "invalid paired observation"
        );
        ensure!(
            remote.is_some() || matches!(stage, "unconfirmed" | "canceled"),
            "missing paired run"
        );
        let tx = self.0.transaction_with_behavior(Immediate)?;
        let mut pinned_hub = false;
        if placement == "measurement" {
            let item = find_attempt(&tx, attempt)?;
            let schedule = load(&tx, &item.item.run_id)?;
            pinned_hub = node(&schedule, &item.item.node_id)?.is_paired_hub_measurement();
            if pinned_hub && (remote.is_some() || stage == "canceled") {
                let reserved = hub_experiment_id(&tx, &item)?
                    .context("paired Hub measurement has no reserved Research receipt")?;
                ensure!(
                    remote.is_none_or(|id| id == reserved),
                    "paired Hub measurement received a different Research receipt"
                );
            }
        }
        ensure!(tx.execute(
            "UPDATE swarm_measurement_links SET remote_run_id=COALESCE(remote_run_id,?3),stage=?4
             WHERE attempt_id=?1 AND worker_id=?2 AND placement=?5
               AND (?3 IS NULL OR remote_run_id IS NULL OR remote_run_id=?3)
               AND NOT ((?5='agent' OR ?6) AND ?4='canceled' AND ?3 IS NULL AND remote_run_id IS NOT NULL)
               AND ((?4='canceled' AND stage='canceling')
                 OR (?4!='canceled' AND stage IN ('starting','unconfirmed','running','review')))",
            params![attempt,worker,remote,stage,placement,pinned_hub],
        )?==1,"paired placement identity or status changed");
        tx.commit()?;
        Ok(())
    }

    pub fn paired_measurement_states(&self, run: &str) -> Result<Vec<Value>> {
        self.paired_remote_states(run, "measurement")
    }

    pub(super) fn paired_remote_states(&self, run: &str, placement: &str) -> Result<Vec<Value>> {
        let mut stmt = self.0.prepare(
            "SELECT a.id,l.stage,l.kept_bytes FROM swarm_measurement_links l
             JOIN swarm_attempts a ON a.id=l.attempt_id AND a.worker_id=l.worker_id
             WHERE a.run_id=?1 AND l.placement=?2 ORDER BY a.id",
        )?;
        let rows = stmt.query_map(params![run, placement], |r| {
            let mut value =
                json!({"attemptId":r.get::<_,String>(0)?,"stage":r.get::<_,String>(1)?});
            if let Some(bytes) = r.get::<_, Option<i64>>(2)? {
                value["bytes"] = json!(bytes);
            }
            Ok(value)
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Return exact persisted claims for destination inspection only.
    pub fn pending_paired_measurements(&self) -> Result<Vec<(SwarmDispatch, String)>> {
        self.paired_claims(false, "measurement")
    }

    pub fn pending_measurement_stops(&self) -> Result<Vec<(SwarmDispatch, String)>> {
        self.paired_claims(true, "measurement")
    }

    pub(super) fn paired_claims(
        &self,
        cancel: bool,
        placement: &str,
    ) -> Result<Vec<(SwarmDispatch, String)>> {
        let mut stmt = self.0.prepare(
            "SELECT a.id,a.worker_id,s.policy_revision
             FROM swarm_attempts a JOIN swarm_schedules s ON a.run_id=s.run_id
             JOIN swarm_runs r ON r.id=a.run_id
             JOIN swarm_measurement_links l ON l.attempt_id=a.id AND l.worker_id=a.worker_id
             WHERE l.placement=?2 AND ((?1 AND l.stage='canceling' AND a.status='canceled')
                OR (NOT ?1 AND r.status IN ('running','paused') AND a.status='running'))
             ORDER BY a.started_at,a.id",
        )?;
        let rows = stmt.query_map(params![cancel, placement], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
        rows.map(|row| {
            let (id, worker, policy) = row?;
            let task = self.read_swarm_dispatch_claim(&id, policy, &worker)?;
            task.policy.admit_node(&task.node)?;
            Ok((task, worker))
        })
        .collect()
    }

    pub fn swarm_experiment_device_grant(&self, run: &str) -> Result<Option<SwarmDeviceGrant>> {
        let Some(attempt) = run.strip_prefix(EXPERIMENT_PREFIX) else {
            return Ok(None);
        };
        let grant: Option<String> = self
            .0
            .query_row(
                "SELECT json_extract(audit.detail_json,'$.deviceGrant')
             FROM swarm_attempts a JOIN swarm_runs r ON r.id=a.run_id
             JOIN swarm_audit audit ON audit.swarm_id=r.swarm_id AND audit.run_id=r.id
               AND audit.actor_id=a.worker_id AND audit.action='claim'
             WHERE a.id=?1 AND json_extract(audit.detail_json,'$.attemptId')=a.id
               AND json_type(audit.detail_json,'$.deviceGrant') IS NOT NULL",
                [attempt],
                |row| row.get(0),
            )
            .optional()?;
        grant
            .map(|value| serde_json::from_str(&value).map_err(Into::into))
            .transpose()
    }

    pub fn recover_swarm_workers(&mut self, now: &str) -> Result<()> {
        let claims = {
            let mut stmt = self.0.prepare(
                "SELECT a.id, a.worker_id, s.policy_revision
                 FROM swarm_attempts a JOIN swarm_schedules s ON a.run_id=s.run_id
                 JOIN swarm_runs r ON r.id=a.run_id
                 WHERE r.status IN ('running','paused') AND a.status='running'
                   AND a.worker_id GLOB 'swarmworker_*'",
            )?;
            stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (attempt, worker, policy) in claims {
            let task = self.read_swarm_dispatch_claim(&attempt, policy, &worker)?;
            if task.attempt.status != "running" {
                continue;
            }
            if task.node.paired_agent.is_some() {
                continue;
            }
            if task.node.kind == SwarmNodeKind::Experiment {
                if task.node.paired_measurement.is_none() {
                    self.settle_linked_experiment(&task, &worker, now)?;
                }
                continue;
            }
            let key = format!("swarm-agent-v1:{attempt}");
            let message = swarm_queue_id(&key);
            let mut confirmed = false;
            if let Some(agent) = task.node.agent_id.as_deref()
                && self.swarm_queue_receipt(&key)?.as_deref() == Some(message.as_str())
            {
                let state = self.send_outcome(agent, &message)?;
                confirmed = state.as_deref() == Some("completed");
                if matches!(state.as_deref(), Some("held" | "queued"))
                    && !self.dispatching(agent, &message)?
                {
                    self.withdraw_swarm_after_restart(agent, &message)?;
                }
            }
            let outcome = SwarmAttemptResult {
                success: confirmed,
                spent_cents: task.reserved_cents,
                failure_reason: (!confirmed).then(|| "Host restarted without a confirmed agent result. Review the agent before retrying; no prompt was replayed.".into()),
                summary: confirmed.then(|| format!("Agent turn completed: {message}")),
                metrics: Default::default(),
            };
            self.finish_swarm_attempt(&attempt, policy, &worker, &outcome, now)?;
        }
        Ok(())
    }

    /// Called on the same database actor as a human decision or cancellation.
    /// A lost wakeup is harmless: startup reads the same immutable decision.
    pub fn reconcile_swarm_experiment(&mut self, run: &str, now: &str) -> Result<()> {
        let attempt = if let Some(id) = run.strip_prefix(EXPERIMENT_PREFIX) {
            id.to_owned()
        } else if run.starts_with(HUB_RECEIPT_PREFIX) {
            let Some(id) = self.0.query_row(
                "SELECT json_extract(detail_json,'$.attemptId') FROM swarm_audit
                 WHERE action='hub.measurement.bind' AND json_extract(detail_json,'$.experimentRunId')=?1",
                [run], |row| row.get::<_, String>(0),
            ).optional()? else { return Ok(()) };
            id
        } else {
            return Ok(());
        };
        let binding: Option<(String, String, i64)> = self
            .0
            .query_row(
                "SELECT a.id,a.worker_id,s.policy_revision FROM swarm_attempts a
             JOIN swarm_schedules s ON a.run_id=s.run_id
             WHERE a.id=?1 AND a.status='running' AND a.worker_id GLOB 'swarmworker_*'",
                [attempt],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((attempt, worker, policy)) = binding {
            let task = self.read_swarm_dispatch_claim(&attempt, policy, &worker)?;
            ensure!(
                task.node.kind == SwarmNodeKind::Experiment,
                "not a swarm experiment"
            );
            if task.node.paired_measurement.is_none()
                && task.node.hub_measurement.is_some() == run.starts_with(HUB_RECEIPT_PREFIX)
            {
                self.settle_linked_experiment(&task, &worker, now)?;
            }
        }
        Ok(())
    }

    fn settle_linked_experiment(
        &mut self,
        task: &SwarmDispatch,
        worker: &str,
        now: &str,
    ) -> Result<()> {
        let id = if task.node.hub_measurement.is_some() {
            hub_experiment_id(&self.0, &find_attempt(&self.0, &task.attempt.id)?)?
        } else {
            Some(format!("{EXPERIMENT_PREFIX}{}", task.attempt.id))
        };
        let result = if let Some(id) = id {
            let Some(result) = self.linked_experiment_result(task, &id)? else {
                return Ok(());
            };
            result
        } else {
            SwarmAttemptResult {
                success: false,
                spent_cents: 0,
                summary: None,
                metrics: Default::default(),
                failure_reason: Some(
                    "No bound Hub measurement receipt after restart; nothing was relaunched".into(),
                ),
            }
        };
        self.finish_swarm_attempt(&task.attempt.id, task.policy_revision, worker, &result, now)?;
        Ok(())
    }

    pub fn linked_experiment_result(
        &self,
        task: &SwarmDispatch,
        id: &str,
    ) -> Result<Option<SwarmAttemptResult>> {
        ensure!(
            task.node.paired_measurement.is_none(),
            "unexpected paired experiment receipt"
        );
        let hub = task.node.hub_measurement.is_some();
        let expected = if hub {
            let attempt = find_attempt(&self.0, &task.attempt.id)?;
            let schedule = load(&self.0, &attempt.item.run_id)?;
            let receipt = hub_experiment_id(&self.0, &attempt)?;
            ensure!(
                dispatch(&self.0, &schedule, attempt)? == *task,
                "Hub measurement claim changed"
            );
            receipt
        } else {
            Some(format!("{EXPERIMENT_PREFIX}{}", task.attempt.id))
        };
        ensure!(
            expected.as_deref() == Some(id),
            "unexpected swarm experiment receipt"
        );
        let failure = |reason: &str| {
            Some(SwarmAttemptResult {
                success: false,
                spent_cents: 0,
                summary: None,
                metrics: Default::default(),
                failure_reason: Some(format!("Experiment {id}: {reason}")),
            })
        };
        let bound = self
            .0
            .prepare_cached(
                "SELECT 1 FROM experiment_runs r JOIN experiments e ON r.experiment_id=e.id
             WHERE r.id=?1 AND e.id=?2 AND e.workspace_id=?3",
            )?
            .exists(params![id, task.node.experiment_id, task.workspace_id])?;
        if !bound || (hub && !hub_receipt_matches(&self.0, task, id)?) {
            return Ok(failure(
                "no matching receipt after restart; nothing was relaunched",
            ));
        }
        let run = self.experiment_run(id)?;
        match run.status {
            Status::Preparing | Status::Running | Status::Evaluating => return Ok(None),
            Status::Kept | Status::Paused => {}
            status => return Ok(failure(&format!("ended with {status:?}"))),
        }
        let definition = self.experiment(&run.experiment_id)?;
        let attempts = self.experiment_attempts(id)?;
        let metrics = self.experiment_metrics(id)?;
        let ([attempt], [metric]) = (attempts.as_slice(), metrics.as_slice()) else {
            return Ok(failure("a single host measurement is required"));
        };
        if attempt.id != metric.attempt_id
            || attempt.status != "measured"
            || attempt.candidate_revision.is_none()
            || attempt.metric_value.as_ref() != Some(&metric.value)
            || metric.name != definition.evaluator.metric_name
            || metric.direction != definition.evaluator.direction
            || metric.evaluator_version != definition.evaluator.version
        {
            return Ok(failure(
                "the measurement does not match the approved evaluator",
            ));
        }
        if run.status == Status::Paused {
            return Ok(None);
        }
        if attempt.decision != Some(ExperimentDecision::Keep)
            || !self
                .0
                .prepare_cached(
                    "SELECT 1 FROM experiment_decisions WHERE run_id=?1 AND decision='keep'",
                )?
                .exists([id])?
            || !definition.evaluator.measured_target_met(&metric.value)?
        {
            return Ok(failure("missing or invalid keep decision"));
        }
        let mut values = std::collections::BTreeMap::new();
        if let Ok(number) = metric.value.parse::<i64>()
            && swarm_identifier(&metric.name)
        {
            values.insert(metric.name.clone(), number);
        }
        Ok(Some(SwarmAttemptResult {
            success: true,
            spent_cents: 0,
            failure_reason: None,
            metrics: values,
            summary: Some(format!(
                "Experiment {id}: {} = {} (kept)",
                metric.name, metric.value
            )),
        }))
    }
}

/// Stop the exact local experiment inside the parent transaction. This also
/// releases a paused measurement after restart when there is no live observer.
pub(super) fn cancel_linked_experiments(
    db: &Connection,
    schedule: &Schedule,
    now: &str,
) -> Result<()> {
    for node in schedule
        .graph
        .nodes
        .iter()
        .filter(|n| n.kind == SwarmNodeKind::Experiment && n.paired_measurement.is_none())
    {
        if node.hub_measurement.is_some() {
            cancel_bound_hub_experiment(db, schedule, node, now)?;
            continue;
        }
        db.execute(
            "UPDATE experiment_runs SET status='canceled',revision=revision+1,finished_at=?1,
             spent_seconds=spent_seconds+CASE WHEN status='paused' THEN 0 ELSE MAX(1,COALESCE(unixepoch(?1)-unixepoch(started_at),1)) END
             WHERE experiment_id=?2 AND status IN ('preparing','running','evaluating','paused')
               AND id IN (SELECT 'exprun_swarm_'||id FROM swarm_attempts
                           WHERE run_id=?3 AND node_id=?4 AND status='running')",
            params![now,node.experiment_id,schedule.run.id,node.id])?;
        db.execute(
            "UPDATE experiment_attempts SET status='canceled',finished_at=?1
             WHERE status IN ('preparing','running','evaluating','paused') AND run_id IN (
               SELECT e.id FROM experiment_runs e JOIN swarm_attempts a ON e.id='exprun_swarm_'||a.id
               WHERE e.status='canceled' AND e.experiment_id=?2 AND a.run_id=?3 AND a.node_id=?4)",
            params![now,node.experiment_id,schedule.run.id,node.id])?;
    }
    Ok(())
}

fn cancel_bound_hub_experiment(
    db: &Connection,
    schedule: &Schedule,
    node: &SwarmNode,
    now: &str,
) -> Result<()> {
    let Some(attempt) = attempts(db, &schedule.run.id)?.remove(&node.id) else {
        return Ok(());
    };
    if attempt.item.status != "running" {
        return Ok(());
    }
    let Some(receipt) = hub_experiment_id(db, &attempt)? else {
        return Ok(());
    };
    let task = dispatch(db, schedule, attempt)?;
    if hub_receipt_matches(db, &task, &receipt)?
        && db.execute(
            "UPDATE experiment_runs SET status='canceled',revision=revision+1,finished_at=?1,
             spent_seconds=spent_seconds+CASE WHEN status='paused' THEN 0 ELSE MAX(1,COALESCE(unixepoch(?1)-unixepoch(started_at),1)) END
             WHERE id=?2 AND status IN ('preparing','running','evaluating','paused')",
            params![now,receipt],
        )? == 1
    {
        db.execute(
            "UPDATE experiment_attempts SET status='canceled',finished_at=?1
             WHERE run_id=?2 AND status IN ('preparing','running','evaluating','paused')",
            params![now,receipt],
        )?;
    }
    Ok(())
}
