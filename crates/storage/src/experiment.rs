//! Durable storage for bounded, evaluator-protected experiments.

use super::Store;
use anyhow::{Context, Result, ensure};
use pilsner_domain::experiment::{
    EXPERIMENT_DISPATCH_PROTOCOL_V1, ExperimentArtifact, ExperimentAttempt, ExperimentBudget,
    ExperimentDecision, ExperimentDecisionRecord, ExperimentDefinition, ExperimentDispatchRequest,
    ExperimentMetric, ExperimentRun, ExperimentRunStatus, ExperimentSweepResult,
};
use rusqlite::{OptionalExtension, params};

mod paired_measurement;
pub(crate) use paired_measurement::{HUB_RECEIPT_PREFIX, valid_scheduled_research_id};
pub use paired_measurement::{
    ManagedResearchOffer, PairedMeasurementClaim, PairedMeasurementReceipt,
};

fn read_json_column<T: serde::de::DeserializeOwned>(
    row: &rusqlite::Row<'_>,
    column: usize,
) -> rusqlite::Result<Option<T>> {
    row.get::<_, Option<String>>(column)?
        .map(|value| serde_json::from_str(&value).map_err(|_| rusqlite::Error::InvalidQuery))
        .transpose()
}

fn selected_sweep(
    definition: &ExperimentDefinition,
    sweep: &ExperimentSweepResult,
    measurement: (&str, &str, &str),
) -> Result<()> {
    sweep.validate(definition)?;
    let selected = sweep
        .trials
        .get(sweep.selected)
        .context("missing selected sweep trial")?;
    ensure!(
        selected.value == measurement.0
            && selected.digest == measurement.1
            && sweep.source_commit == measurement.2,
        "measurement does not match the selected sweep trial"
    );
    Ok(())
}

impl Store {
    pub fn has_paired_experiment_workspace(&self, device: &str) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM collaboration_memberships m
             JOIN workspaces w ON w.id = m.workspace_id
             WHERE m.subject_id = ?1 AND m.subject_kind = 'device'
               AND m.role IN ('editor','admin') AND m.revoked = 0 AND w.archived = 0
               AND (m.expires_at IS NULL OR unixepoch(m.expires_at) > unixepoch()))",
            [device],
            |row| row.get(0),
        )?)
    }

    /// Build the immutable handoff envelope for a remote adapter. This does
    /// not execute or persist a remote run; the adapter owns that boundary.
    pub fn prepare_remote_experiment_dispatch(
        &self,
        experiment_id: &str,
        run_id: &str,
        request_id: &str,
    ) -> Result<ExperimentDispatchRequest> {
        let definition = self.experiment(experiment_id)?;
        ensure!(
            definition.sweep.is_none(),
            "parameter sweeps require a local evaluator"
        );
        ensure!(
            definition.topology != pilsner_domain::experiment::ExperimentHostTarget::Local,
            "remote dispatch requires a non-local topology"
        );
        let target_host_id = definition
            .target_host_id
            .clone()
            .context("remote experiment target host is required")?;
        let request = ExperimentDispatchRequest {
            protocol: EXPERIMENT_DISPATCH_PROTOCOL_V1,
            request_id: request_id.to_owned(),
            experiment_id: definition.id,
            run_id: run_id.to_owned(),
            workspace_id: definition.workspace_id,
            target_host_id,
            topology: definition.topology,
            baseline_commit: definition.baseline_commit,
            allowed_paths: definition.allowed_paths,
            allowed_commands: definition.allowed_commands,
            provider_allowlist: definition.provider_allowlist,
            budget: definition.budget,
            evaluator: definition.evaluator,
            expected_run_revision: 0,
        };
        request.validate()?;
        Ok(request)
    }

    pub fn create_experiment(
        &mut self,
        definition: &ExperimentDefinition,
    ) -> Result<ExperimentDefinition> {
        definition.validate()?;
        let tx = self.0.transaction()?;
        tx.execute(
            "INSERT INTO experiments(id,workspace_id,owner_id,title,objective,hypothesis,baseline_commit,target_host_id,topology,allowed_paths_json,allowed_commands_json,provider_allowlist_json,budget_json,evaluator_json,created_at,updated_at,sweep_json)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?15,?16)",
            params![
                definition.id, definition.workspace_id, definition.owner_id, definition.title,
                definition.objective, definition.hypothesis, definition.baseline_commit,
                serde_json::to_string(&definition.target_host_id)?,
                serde_json::to_string(&definition.topology)?.trim_matches('"'),
                serde_json::to_string(&definition.allowed_paths)?,
                serde_json::to_string(&definition.allowed_commands)?,
                serde_json::to_string(&definition.provider_allowlist)?,
                serde_json::to_string(&definition.budget)?,
                serde_json::to_string(&definition.evaluator)?,
                definition.created_at,
                definition.sweep.as_ref().map(serde_json::to_string).transpose()?,
            ],
        )?;
        tx.commit()?;
        Ok(definition.clone())
    }

    pub fn experiment_workspace(&self, experiment_id: &str) -> Result<String> {
        Ok(self.0.query_row(
            "SELECT workspace_id FROM experiments WHERE id=?1",
            [experiment_id],
            |row| row.get(0),
        )?)
    }

    pub fn experiment(&self, experiment_id: &str) -> Result<ExperimentDefinition> {
        self.0.query_row(
            "SELECT id,workspace_id,owner_id,title,objective,hypothesis,baseline_commit,target_host_id,topology,allowed_paths_json,allowed_commands_json,provider_allowlist_json,budget_json,evaluator_json,created_at,updated_at,sweep_json FROM experiments WHERE id=?1",
            [experiment_id],
            |row| {
                let target_host: String = row.get(7)?;
                let topology: String = row.get(8)?;
                Ok(ExperimentDefinition {
                    id: row.get(0)?, workspace_id: row.get(1)?, owner_id: row.get(2)?, title: row.get(3)?,
                    objective: row.get(4)?, hypothesis: row.get(5)?, baseline_commit: row.get(6)?,
                    target_host_id: serde_json::from_str(&target_host).map_err(|_| rusqlite::Error::InvalidQuery)?,
                    topology: serde_json::from_value(serde_json::Value::String(topology)).map_err(|_| rusqlite::Error::InvalidQuery)?,
                    allowed_paths: serde_json::from_str(&row.get::<_, String>(9)?).map_err(|_| rusqlite::Error::InvalidQuery)?,
                    allowed_commands: serde_json::from_str(&row.get::<_, String>(10)?).map_err(|_| rusqlite::Error::InvalidQuery)?,
                    provider_allowlist: serde_json::from_str(&row.get::<_, String>(11)?).map_err(|_| rusqlite::Error::InvalidQuery)?,
                    budget: serde_json::from_str(&row.get::<_, String>(12)?).map_err(|_| rusqlite::Error::InvalidQuery)?,
                    evaluator: serde_json::from_str(&row.get::<_, String>(13)?).map_err(|_| rusqlite::Error::InvalidQuery)?,
                    created_at: row.get(14)?, updated_at: row.get(15)?,
                    sweep: read_json_column(row,16)?,
                })
            },
        ).context("experiment not found")
    }

    pub fn list_experiments(&self, workspace_id: &str) -> Result<Vec<ExperimentDefinition>> {
        let mut statement = self.0.prepare(
            "SELECT id FROM experiments WHERE workspace_id=?1 ORDER BY updated_at DESC, id",
        )?;
        let ids = statement.query_map([workspace_id], |row| row.get::<_, String>(0))?;
        ids.map(|id| self.experiment(&id?)).collect()
    }

    pub fn create_experiment_run(&mut self, run: &ExperimentRun) -> Result<ExperimentRun> {
        let definition = self.experiment(&run.experiment_id)?;
        ensure!(
            run.baseline_commit == definition.baseline_commit,
            "run baseline differs from immutable experiment baseline"
        );
        self.0.execute(
            "INSERT INTO experiment_runs(id,experiment_id,status,revision,baseline_commit,started_at,finished_at,spent_seconds,spent_cents,attempt_count,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![run.id, run.experiment_id, serde_json::to_string(&run.status)?.trim_matches('"'), run.revision, run.baseline_commit, run.started_at, run.finished_at, run.spent_seconds as i64, run.spent_cents as i64, run.attempt_count, run.created_at],
        )?;
        Ok(run.clone())
    }

    pub fn experiment_has_active_run(&self, experiment_id: &str) -> Result<bool> {
        Ok(self.0.prepare_cached(
            "SELECT 1 FROM experiment_runs WHERE experiment_id=?1 AND status IN ('preparing','running','evaluating','paused')"
        )?.exists([experiment_id])?)
    }

    /// Start one bounded local run atomically with its first attempt. Remote
    /// targets are dispatched by their host adapters; this method refuses them
    /// so a GUI launch cannot appear durable without an execution boundary.
    pub fn launch_local_experiment(
        &mut self,
        experiment_id: &str,
        run_id: &str,
        attempt_id: &str,
        now: &str,
    ) -> Result<(ExperimentRun, ExperimentAttempt)> {
        let tx = self.0.transaction()?;
        paired_measurement::expire_paired_measurements(&tx, Some(experiment_id), now)?;
        let (baseline_commit, topology, budget_json): (String, String, String) = tx
            .query_row(
                "SELECT baseline_commit,topology,budget_json FROM experiments WHERE id=?1",
                [experiment_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .context("experiment not found")?;
        ensure!(
            topology == "local",
            "local scheduler cannot dispatch a remote experiment target"
        );
        let budget: ExperimentBudget =
            serde_json::from_str(&budget_json).context("experiment budget is invalid")?;
        let active: i64 = tx.query_row(
            "SELECT COUNT(*) FROM experiment_runs WHERE experiment_id=?1 AND status IN ('preparing','running','evaluating','paused')",
            [experiment_id],
            |row| row.get(0),
        )?;
        ensure!(active == 0, "experiment already has an active run");
        tx.execute(
            "INSERT INTO experiment_runs(id,experiment_id,status,revision,baseline_commit,started_at,finished_at,spent_seconds,spent_cents,attempt_count,created_at) VALUES(?1,?2,'running',1,?3,?4,NULL,0,0,1,?4)",
            params![run_id, experiment_id, baseline_commit, now],
        )?;
        tx.execute(
            "INSERT INTO experiment_attempts(id,run_id,attempt,status,candidate_revision,metric_value,decision,failure_reason,started_at,finished_at) VALUES(?1,?2,1,'running',NULL,NULL,NULL,NULL,?3,NULL)",
            params![attempt_id, run_id, now],
        )?;
        tx.commit()?;
        let run = self.experiment_run(run_id)?;
        ensure!(
            run.attempt_count <= budget.max_attempts,
            "experiment attempt budget exceeded"
        );
        let attempt = self
            .experiment_attempts(run_id)?
            .into_iter()
            .next()
            .context("experiment attempt not found")?;
        Ok((run, attempt))
    }

    /// The run identity is the durable receipt. Replays return the committed
    /// run, including after it completes, without spending another attempt.
    pub fn receive_experiment_launch(
        &mut self,
        experiment_id: &str,
        run_id: &str,
        attempt_id: &str,
        now: &str,
    ) -> Result<ExperimentRun> {
        let receipt: Option<String> = self
            .0
            .query_row(
                "SELECT experiment_id FROM experiment_runs WHERE id=?1",
                [run_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(previous) = receipt {
            ensure!(
                previous == experiment_id,
                "experiment launch receipt already used"
            );
            return self.experiment_run(run_id);
        }
        let (run, _) = self.launch_local_experiment(experiment_id, run_id, attempt_id, now)?;
        Ok(run)
    }

    pub fn experiment_runs(&self, experiment_id: &str) -> Result<Vec<ExperimentRun>> {
        let mut statement = self.0.prepare("SELECT id,experiment_id,status,revision,baseline_commit,started_at,finished_at,spent_seconds,spent_cents,attempt_count,created_at FROM experiment_runs WHERE experiment_id=?1 ORDER BY created_at DESC,id")?;
        let rows = statement.query_map([experiment_id], |row| {
            let status: String = row.get(2)?;
            Ok(ExperimentRun {
                id: row.get(0)?,
                experiment_id: row.get(1)?,
                status: serde_json::from_value(serde_json::Value::String(status))
                    .map_err(|_| rusqlite::Error::InvalidQuery)?,
                revision: row.get(3)?,
                baseline_commit: row.get(4)?,
                started_at: row.get(5)?,
                finished_at: row.get(6)?,
                spent_seconds: row.get::<_, i64>(7)? as u64,
                spent_cents: row.get::<_, i64>(8)? as u64,
                attempt_count: row.get(9)?,
                created_at: row.get(10)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Controls apply to the run and revision the operator actually saw.
    pub fn control_experiment(
        &mut self,
        run_id: &str,
        revision: i64,
        action: &str,
        now: &str,
    ) -> Result<ExperimentRun> {
        use ExperimentRunStatus as State;
        let run = self.experiment_run(run_id)?;
        ensure!(revision == run.revision, "stale experiment revision");
        let definition = self.experiment(&run.experiment_id)?;
        let tx = self.0.transaction()?;
        let attempt: String = tx.query_row(
            "SELECT status FROM experiment_attempts WHERE run_id=?1 AND attempt=?2",
            params![run.id, run.attempt_count],
            |row| row.get(0),
        )?;
        match (action, run.status) {
            ("retry", State::Crashed) | ("resume", State::Paused) => {
                ensure!(
                    attempt != "measured",
                    "review the measurement before starting another run"
                );
                ensure!(
                    run.attempt_count < definition.budget.max_attempts,
                    "experiment attempt budget exceeded"
                );
                ensure!(
                    run.spent_seconds
                        < definition
                            .budget
                            .compute_seconds
                            .min(definition.budget.wall_clock_seconds),
                    "experiment time budget exhausted"
                );
                let changed = tx.execute(
                    "UPDATE experiment_runs SET status='running',revision=revision+1,finished_at=NULL,attempt_count=attempt_count+1
                     WHERE id=?1 AND revision=?2 AND NOT EXISTS (
                         SELECT 1 FROM experiment_runs WHERE experiment_id=?3 AND id<>?1
                         AND status IN ('running','preparing','evaluating','paused'))",
                    params![run_id, revision, run.experiment_id])?;
                ensure!(changed == 1, "stale experiment or active run");
                tx.execute(
                    "INSERT INTO experiment_attempts(id,run_id,attempt,status,started_at) VALUES(?1,?2,?3,'running',?4)",
                    params![pilsner_domain::id("expattempt"),run_id,run.attempt_count+1,now])?;
            }
            ("pause", State::Running | State::Evaluating)
            | ("cancel" | "emergencyStop", State::Running | State::Evaluating | State::Paused) => {
                let status = if action == "pause" {
                    "paused"
                } else {
                    "canceled"
                };
                let changed = tx.execute(
                    "UPDATE experiment_runs SET status=?1,revision=revision+1,
                     finished_at=CASE WHEN ?1='canceled' THEN ?2 END,
                     spent_seconds=spent_seconds+CASE WHEN status='paused' THEN 0 ELSE MAX(1,COALESCE(unixepoch(?2)-unixepoch(
                         (SELECT started_at FROM experiment_attempts WHERE run_id=?3 AND attempt=?4)),1)) END
                     WHERE id=?3 AND attempt_count=?4 AND revision=?5",
                    params![status,now,run_id,run.attempt_count,revision])?;
                ensure!(changed == 1, "stale experiment revision");
                tx.execute("UPDATE experiment_attempts SET status=?1,finished_at=?2 WHERE run_id=?3 AND attempt=?4 AND status<>'measured'",
                    params![status,now,run_id,run.attempt_count])?;
            }
            _ => anyhow::bail!("invalid experiment state transition"),
        }
        tx.commit()?;
        self.experiment_run(run_id)
    }

    pub fn recover_experiments(&mut self) -> Result<()> {
        let now = self.now()?;
        let tx = self.0.transaction()?;
        paired_measurement::expire_paired_measurements(&tx, None, &now)?;
        tx.execute("UPDATE experiment_runs SET status='crashed',revision=revision+1,finished_at=?1,
            spent_seconds=spent_seconds+MAX(1,COALESCE(unixepoch(?1)-unixepoch((SELECT started_at FROM experiment_attempts
            WHERE run_id=experiment_runs.id AND attempt=experiment_runs.attempt_count)),1))
            WHERE status IN ('preparing','running','evaluating')", [&now])?;
        tx.execute("UPDATE experiment_attempts SET status='crashed',failure_reason='Host restarted; retry requires fresh authorization',finished_at=?1
            WHERE status IN ('running','evaluating') AND run_id IN (SELECT id FROM experiment_runs WHERE status='crashed')", [&now])?;
        tx.commit()?;
        Ok(())
    }

    /// Only the owner of a newly allocated attempt may start the evaluator.
    pub fn claim_experiment_attempt(
        &mut self,
        run: &ExperimentRun,
        attempt_id: &str,
    ) -> Result<Option<ExperimentRun>> {
        let tx = self.0.transaction()?;
        let claimed = tx.execute(
            "UPDATE experiment_runs SET status='evaluating',revision=revision+1
             WHERE id=?1 AND revision=?2 AND status='running' AND EXISTS (
                 SELECT 1 FROM experiment_attempts WHERE id=?3 AND run_id=?1 AND status='running'
                 AND attempt=experiment_runs.attempt_count)",
            params![run.id, run.revision, attempt_id],
        )?;
        if claimed == 0 {
            return Ok(None);
        }
        tx.execute(
            "UPDATE experiment_attempts SET status='evaluating' WHERE id=?1",
            [attempt_id],
        )?;
        tx.commit()?;
        self.experiment_run(&run.id).map(Some)
    }

    /// Publish all evidence together. A paused or canceled worker cannot commit late output.
    pub fn finish_experiment_attempt(
        &mut self,
        run: &ExperimentRun,
        attempt_id: &str,
        elapsed: u64,
        result: Result<(&str, &str, &str), &str>,
    ) -> Result<bool> {
        self.finish_experiment_result(run, attempt_id, elapsed, result, None)
    }

    /// A sweep's sorted result, selected measurement and provenance are one receipt.
    pub fn finish_experiment_measurement(
        &mut self,
        run: &ExperimentRun,
        attempt_id: &str,
        elapsed: u64,
        measurement: (&str, &str, &str),
        sweep: Option<&ExperimentSweepResult>,
    ) -> Result<bool> {
        self.finish_experiment_result(run, attempt_id, elapsed, Ok(measurement), sweep)
    }

    fn finish_experiment_result(
        &mut self,
        run: &ExperimentRun,
        attempt_id: &str,
        elapsed: u64,
        result: Result<(&str, &str, &str), &str>,
        sweep: Option<&ExperimentSweepResult>,
    ) -> Result<bool> {
        let now = self.now()?;
        let definition = self.experiment(&run.experiment_id)?;
        let evaluator = &definition.evaluator;
        let spent = run.spent_seconds.saturating_add(elapsed.max(1));
        let result = if spent
            > definition
                .budget
                .compute_seconds
                .min(definition.budget.wall_clock_seconds)
        {
            Err("Experiment time budget exhausted")
        } else {
            result
        };
        let tx = self.0.transaction()?;
        let status = if result.is_ok() { "paused" } else { "crashed" };
        let updated=tx.execute("UPDATE experiment_runs SET status=?1,spent_seconds=?2,revision=revision+1,finished_at=CASE WHEN ?1='crashed' THEN ?3 END
          WHERE id=?4 AND experiment_id=?5 AND revision=?6 AND status='evaluating' AND spent_seconds=?8 AND EXISTS (
          SELECT 1 FROM experiment_attempts WHERE id=?7 AND run_id=?4 AND attempt=experiment_runs.attempt_count AND status='evaluating')",
          params![status,i64::try_from(spent)?,now,run.id,run.experiment_id,run.revision,attempt_id,i64::try_from(run.spent_seconds)?])?;
        if updated == 0 {
            return Ok(false);
        }
        match result {
            Ok((value, digest, candidate)) => {
                ensure!(
                    definition.sweep.is_some() == sweep.is_some(),
                    "sweep evidence must match the experiment definition"
                );
                let evidence = sweep
                    .map(|sweep| {
                        selected_sweep(&definition, sweep, (value, digest, candidate))?;
                        Ok::<_, anyhow::Error>(serde_json::to_string(sweep)?)
                    })
                    .transpose()?;
                pilsner_domain::experiment::finite_metric(value)?;
                ensure!(
                    digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
                    "invalid measurement digest"
                );
                ensure!(
                    matches!(candidate.len(), 40 | 64)
                        && candidate.bytes().all(|b| b.is_ascii_hexdigit()),
                    "invalid candidate revision"
                );
                let provenance = format!(
                    "Baseline {} · Candidate {} · Evaluator {}",
                    definition.baseline_commit, candidate, evaluator.version
                );
                let direction = serde_json::to_value(evaluator.direction)?;
                let kind = "evaluation";
                let title = "Evaluator result";
                let previous = if evidence.is_some() {
                    tx.query_row(
                        "SELECT COALESCE((SELECT SUM(LENGTH(CAST(digest||title||kind||provenance AS BLOB)))
                             FROM experiment_artifacts WHERE run_id=?1),0)
                             + COALESCE((SELECT SUM(LENGTH(CAST(sweep_result_json AS BLOB)))
                             FROM experiment_attempts WHERE run_id=?1),0)",
                        [&run.id], |row| row.get::<_,i64>(0),
                    )? as u64
                } else {
                    0
                };
                ensure!(
                    previous
                        + (digest.len()
                            + provenance.len()
                            + title.len()
                            + kind.len()
                            + evidence.as_ref().map_or(0, String::len))
                            as u64
                        <= definition.budget.max_artifact_bytes,
                    "experiment artifact budget exceeded"
                );
                tx.execute("INSERT INTO experiment_metrics(id,run_id,attempt_id,name,value,direction,evaluator_version,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                    params![pilsner_domain::id("expmetric"),run.id,attempt_id,evaluator.metric_name,value,direction.as_str(),evaluator.version,now])?;
                tx.execute("INSERT INTO experiment_artifacts(id,run_id,attempt_id,kind,title,digest,provenance,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                    params![pilsner_domain::id("expartifact"),run.id,attempt_id,kind,title,digest,provenance,now])?;
                tx.execute("UPDATE experiment_attempts SET status='measured',candidate_revision=?1,metric_value=?2,finished_at=?3,sweep_result_json=?5 WHERE id=?4",
                    params![candidate,value,now,attempt_id,evidence])?;
                Self::queue_workflow_review(
                    &tx,
                    "experiment_review",
                    &definition.workspace_id,
                    &run.id,
                )?;
            }
            Err(reason) => {
                tx.execute("UPDATE experiment_attempts SET status='crashed',failure_reason=?1,finished_at=?2 WHERE id=?3",
                    params![reason,now,attempt_id])?;
            }
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn experiment_run(&self, run_id: &str) -> Result<ExperimentRun> {
        let run = self
            .experiment_runs_by_id(run_id)?
            .context("experiment run not found")?;
        Ok(run)
    }

    fn experiment_runs_by_id(&self, run_id: &str) -> Result<Option<ExperimentRun>> {
        self.0.query_row("SELECT id,experiment_id,status,revision,baseline_commit,started_at,finished_at,spent_seconds,spent_cents,attempt_count,created_at FROM experiment_runs WHERE id=?1", [run_id], |row| {
            let status: String = row.get(2)?;
            Ok(ExperimentRun { id: row.get(0)?, experiment_id: row.get(1)?, status: serde_json::from_value(serde_json::Value::String(status)).map_err(|_| rusqlite::Error::InvalidQuery)?, revision: row.get(3)?, baseline_commit: row.get(4)?, started_at: row.get(5)?, finished_at: row.get(6)?, spent_seconds: row.get::<_, i64>(7)? as u64, spent_cents: row.get::<_, i64>(8)? as u64, attempt_count: row.get(9)?, created_at: row.get(10)? })
        }).optional().map_err(Into::into)
    }

    pub fn experiment_run_workspace(&self, run_id: &str) -> Result<String> {
        Ok(self.0.query_row("SELECT e.workspace_id FROM experiment_runs r JOIN experiments e ON e.id=r.experiment_id WHERE r.id=?1", [run_id], |row| row.get(0))?)
    }

    pub fn create_experiment_attempt(
        &mut self,
        attempt: &ExperimentAttempt,
    ) -> Result<ExperimentAttempt> {
        let run = self.experiment_run(&attempt.run_id)?;
        let definition = self.experiment(&run.experiment_id)?;
        ensure!(
            definition.sweep.is_none() && attempt.sweep_result.is_none(),
            "only the host evaluator may publish sweep evidence"
        );
        ensure!(
            attempt.attempt > 0 && attempt.attempt <= definition.budget.max_attempts,
            "experiment attempt budget exceeded"
        );
        self.0.execute("INSERT INTO experiment_attempts(id,run_id,attempt,status,candidate_revision,metric_value,decision,failure_reason,started_at,finished_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)", params![attempt.id, attempt.run_id, attempt.attempt, attempt.status, attempt.candidate_revision, attempt.metric_value, attempt.decision.as_ref().map(serde_json::to_string).transpose()?.map(|s| s.trim_matches('"').to_owned()), attempt.failure_reason, attempt.started_at, attempt.finished_at])?;
        self.0.execute("UPDATE experiment_runs SET attempt_count=MAX(attempt_count,?1),revision=revision+1 WHERE id=?2", params![attempt.attempt, attempt.run_id])?;
        Ok(attempt.clone())
    }

    pub fn experiment_attempts(&self, run_id: &str) -> Result<Vec<ExperimentAttempt>> {
        let mut statement = self.0.prepare("SELECT id,run_id,attempt,status,candidate_revision,metric_value,decision,failure_reason,started_at,finished_at,sweep_result_json FROM experiment_attempts WHERE run_id=?1 ORDER BY attempt")?;
        let rows = statement.query_map([run_id], |row| {
            let decision: Option<String> = row.get(6)?;
            Ok(ExperimentAttempt {
                id: row.get(0)?,
                run_id: row.get(1)?,
                attempt: row.get(2)?,
                status: row.get(3)?,
                candidate_revision: row.get(4)?,
                metric_value: row.get(5)?,
                decision: decision
                    .map(|d| {
                        serde_json::from_value(serde_json::Value::String(d))
                            .map_err(|_| rusqlite::Error::InvalidQuery)
                    })
                    .transpose()?,
                failure_reason: row.get(7)?,
                started_at: row.get(8)?,
                finished_at: row.get(9)?,
                sweep_result: read_json_column(row, 10)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn record_experiment_metric(
        &mut self,
        metric: &ExperimentMetric,
    ) -> Result<ExperimentMetric> {
        let run = self.experiment_run(&metric.run_id)?;
        let definition = self.experiment(&run.experiment_id)?;
        self.check_experiment_evidence(&run, Some(&metric.attempt_id))?;
        pilsner_domain::experiment::finite_metric(&metric.value)?;
        ensure!(
            metric.name == definition.evaluator.metric_name
                && metric.direction == definition.evaluator.direction
                && metric.evaluator_version == definition.evaluator.version,
            "metric does not match immutable evaluator"
        );
        self.0.execute("INSERT INTO experiment_metrics(id,run_id,attempt_id,name,value,direction,evaluator_version,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)", params![metric.id, metric.run_id, metric.attempt_id, metric.name, metric.value, serde_json::to_string(&metric.direction)?.trim_matches('"'), metric.evaluator_version, metric.created_at])?;
        Ok(metric.clone())
    }

    pub fn experiment_metrics(&self, run_id: &str) -> Result<Vec<ExperimentMetric>> {
        let mut statement = self.0.prepare("SELECT id,run_id,attempt_id,name,value,direction,evaluator_version,created_at FROM experiment_metrics WHERE run_id=?1 ORDER BY created_at,id")?;
        let rows = statement.query_map([run_id], Self::metric_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn metric_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ExperimentMetric> {
        let direction: String = row.get(5)?;
        Ok(ExperimentMetric {
            id: row.get(0)?,
            run_id: row.get(1)?,
            attempt_id: row.get(2)?,
            name: row.get(3)?,
            value: row.get(4)?,
            direction: serde_json::from_value(serde_json::Value::String(direction))
                .map_err(|_| rusqlite::Error::InvalidQuery)?,
            evaluator_version: row.get(6)?,
            created_at: row.get(7)?,
        })
    }

    /// Show only the last host-measured attempt per run, never a client observation.
    pub fn experiment_metric_history(&self, experiment: &str) -> Result<Vec<ExperimentMetric>> {
        let mut stmt = self.0.prepare(
            "SELECT m.id,m.run_id,m.attempt_id,m.name,m.value,m.direction,m.evaluator_version,m.created_at
             FROM experiment_runs r JOIN experiment_attempts a ON a.run_id=r.id AND a.attempt=r.attempt_count
             JOIN experiment_metrics m ON m.run_id=r.id AND m.attempt_id=a.id
             WHERE r.experiment_id=?1 AND a.status='measured' AND a.candidate_revision IS NOT NULL
               AND m.value=a.metric_value AND r.status IN ('kept','discarded','paused')
               AND (SELECT COUNT(*) FROM experiment_metrics p WHERE p.run_id=r.id AND p.attempt_id=a.id)=1
             ORDER BY r.created_at DESC,r.id LIMIT 24")?;
        let rows = stmt.query_map([experiment], Self::metric_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn experiment_review_reason(&self, run: &str) -> Result<Option<String>> {
        Ok(self.0.query_row(
            "SELECT reason FROM experiment_decisions WHERE run_id=?1 ORDER BY created_at DESC,id LIMIT 1",
            [run], |row| row.get(0)).optional()?)
    }

    pub fn record_experiment_artifact(
        &mut self,
        artifact: &ExperimentArtifact,
    ) -> Result<ExperimentArtifact> {
        let run = self.experiment_run(&artifact.run_id)?;
        let definition = self.experiment(&run.experiment_id)?;
        self.check_experiment_evidence(&run, artifact.attempt_id.as_deref())?;
        let used: i64 = self.0.query_row(
            "SELECT COALESCE(SUM(LENGTH(CAST(digest||title||kind||provenance AS BLOB))),0) FROM experiment_artifacts WHERE run_id=?1",
            [artifact.run_id.as_str()],
            |row| row.get(0),
        )?;
        ensure!(
            used as u64
                + (artifact.digest.len()
                    + artifact.kind.len()
                    + artifact.provenance.len()
                    + artifact.title.len()) as u64
                <= definition.budget.max_artifact_bytes,
            "experiment artifact budget exceeded"
        );
        self.0.execute("INSERT INTO experiment_artifacts(id,run_id,attempt_id,kind,title,digest,provenance,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)", params![artifact.id, artifact.run_id, artifact.attempt_id, artifact.kind, artifact.title, artifact.digest, artifact.provenance, artifact.created_at])?;
        Ok(artifact.clone())
    }

    pub fn experiment_artifacts(&self, run_id: &str) -> Result<Vec<ExperimentArtifact>> {
        let mut statement = self.0.prepare("SELECT id,run_id,attempt_id,kind,title,digest,provenance,created_at FROM experiment_artifacts WHERE run_id=?1 ORDER BY created_at,id")?;
        let rows = statement.query_map([run_id], |row| {
            Ok(ExperimentArtifact {
                id: row.get(0)?,
                run_id: row.get(1)?,
                attempt_id: row.get(2)?,
                kind: row.get(3)?,
                title: row.get(4)?,
                digest: row.get(5)?,
                provenance: row.get(6)?,
                created_at: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn check_experiment_evidence(&self, run: &ExperimentRun, attempt: Option<&str>) -> Result<()> {
        let definition = self.experiment(&run.experiment_id)?;
        ensure!(
            run.status == ExperimentRunStatus::Running,
            "run does not accept external evidence"
        );
        ensure!(
            !definition.evaluator.command.starts_with("python3 ")
                && !definition
                    .evaluator
                    .command
                    .starts_with(pilsner_domain::experiment::BUN_EVALUATOR_PREFIX)
                && definition.evaluator.command != "pilsner:source-bytes"
                && definition.sweep.is_none(),
            "only the host evaluator may publish this evidence"
        );
        if let Some(attempt) = attempt {
            ensure!(self.0.query_row("SELECT EXISTS (SELECT 1 FROM experiment_attempts WHERE run_id=?1 AND id=?2 AND attempt=?3 AND status='running')",
                params![run.id,attempt,run.attempt_count], |row| row.get::<_,bool>(0))?, "attempt does not belong to this run");
        }
        Ok(())
    }

    pub fn decide_experiment(
        &mut self,
        record: &ExperimentDecisionRecord,
    ) -> Result<(ExperimentDecisionRecord, bool)> {
        ensure!(
            !record.reason.trim().is_empty()
                && record.reason.len() <= 2000
                && !record.idempotency_key.trim().is_empty()
                && record.idempotency_key.len() <= 256,
            "a bounded reason and receipt key are required"
        );
        let current = self.experiment_run(&record.run_id)?;
        let definition = self.experiment(&current.experiment_id)?;
        let tx = self.0.transaction()?;
        let existing = tx.query_row("SELECT id,run_id,decision,reason,actor_id,idempotency_key,created_at FROM experiment_decisions WHERE idempotency_key=?1", [record.idempotency_key.as_str()], Self::decision_row).optional()?;
        if let Some(existing) = existing {
            ensure!(
                existing.run_id == record.run_id
                    && existing.decision == record.decision
                    && existing.actor_id == record.actor_id
                    && existing.reason == record.reason,
                "idempotency key is bound to another experiment decision"
            );
            return Ok((existing, false));
        }
        ensure!(
            current.status == ExperimentRunStatus::Paused,
            "experiment has no result to review"
        );
        let (attempt,value,candidate,sweep) = tx.query_row(
            "SELECT id,metric_value,candidate_revision,sweep_result_json
             FROM experiment_attempts WHERE run_id=?1 AND attempt=?2 AND status='measured' AND candidate_revision IS NOT NULL",
            params![current.id,current.attempt_count],|r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,read_json_column::<ExperimentSweepResult>(r,3)?))).context("a host measurement is required")?;
        if record.decision == ExperimentDecision::Keep {
            if definition.sweep.is_some() {
                let result = sweep.as_ref().context("a host sweep result is required")?;
                let digest: String = tx
                    .query_row(
                        "SELECT a.digest FROM experiment_artifacts a
                     JOIN experiment_metrics m ON m.run_id=a.run_id AND m.attempt_id=a.attempt_id
                     WHERE a.run_id=?1 AND a.attempt_id=?2 AND a.kind='evaluation' AND m.value=?3",
                        params![current.id, attempt, value],
                        |r| r.get(0),
                    )
                    .context("matching host sweep evidence is required")?;
                selected_sweep(&definition, result, (&value, &digest, &candidate))?;
                ensure!(
                    result.selected != 0,
                    "no sweep alternative improved on the original"
                );
            }
            ensure!(
                definition.evaluator.measured_target_met(&value)?,
                "measurement did not meet the required target"
            );
        }
        let status = match record.decision {
            ExperimentDecision::Keep => "kept",
            ExperimentDecision::Discard => "discarded",
            ExperimentDecision::Crash => anyhow::bail!("only the supervisor records crashes"),
        };
        let decision = serde_json::to_value(record.decision)?;
        let changed=tx.execute("UPDATE experiment_runs SET status=?1,finished_at=?2,revision=revision+1 WHERE id=?3 AND revision=?4 AND status='paused'",
            params![status,record.created_at,current.id,current.revision])?;
        ensure!(changed == 1, "stale experiment decision");
        tx.execute(
            "UPDATE experiment_attempts SET decision=?1 WHERE id=?2",
            params![decision.as_str(), attempt],
        )?;
        tx.execute("INSERT INTO experiment_decisions(id,run_id,decision,reason,actor_id,idempotency_key,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7)", params![record.id,record.run_id,decision.as_str(),record.reason,record.actor_id,record.idempotency_key,record.created_at])?;
        tx.commit()?;
        Ok((record.clone(), true))
    }

    fn decision_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ExperimentDecisionRecord> {
        let decision: String = row.get(2)?;
        Ok(ExperimentDecisionRecord {
            id: row.get(0)?,
            run_id: row.get(1)?,
            decision: serde_json::from_value(serde_json::Value::String(decision))
                .map_err(|_| rusqlite::Error::InvalidQuery)?,
            reason: row.get(3)?,
            actor_id: row.get(4)?,
            idempotency_key: row.get(5)?,
            created_at: row.get(6)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilsner_domain::experiment::{
        ExperimentBudget, ExperimentEvaluator, ExperimentHostTarget, ExperimentMetricDirection,
        ExperimentSweep, ExperimentTrial,
    };
    use pilsner_domain::{Workspace, id};
    use tempfile::tempdir;

    fn definition(workspace_id: &str) -> ExperimentDefinition {
        ExperimentDefinition {
            id: id("exp"),
            workspace_id: workspace_id.into(),
            owner_id: "owner".into(),
            title: "Bench".into(),
            objective: "Improve score".into(),
            hypothesis: "Cache helps".into(),
            baseline_commit: "abc".into(),
            target_host_id: None,
            topology: ExperimentHostTarget::Local,
            allowed_paths: vec!["src".into()],
            allowed_commands: vec!["cargo test".into()],
            provider_allowlist: vec![],
            budget: ExperimentBudget::default(),
            evaluator: ExperimentEvaluator {
                command: "cargo test bench".into(),
                metric_name: "score".into(),
                direction: ExperimentMetricDirection::HigherIsBetter,
                target_value: None,
                tolerance: None,
                version: "v1".into(),
                protected_paths: vec!["tests".into()],
            },
            created_at: "now".into(),
            updated_at: "now".into(),
            sweep: None,
        }
    }

    fn sweep_fixture(budget: u64) -> Result<(tempfile::TempDir, Store, ExperimentDefinition)> {
        let dir = tempdir()?;
        let mut store = Store::open(&dir.path().join("host.db"))?;
        let (workspace, _, _) = store.open_project("sweep", "/sweep-fixture", "sweep", false)?;
        let mut spec = definition(&workspace.id);
        spec.target_host_id = Some("fixture-host".into());
        spec.baseline_commit = "a".repeat(40);
        spec.budget.provider_budget_cents = 0;
        spec.budget.max_artifact_bytes = budget;
        spec.allowed_paths = vec!["src.txt".into()];
        spec.evaluator.command = "pilsner:source-bytes".into();
        spec.evaluator.metric_name = "bytes".into();
        spec.evaluator.direction = ExperimentMetricDirection::LowerIsBetter;
        spec.evaluator.protected_paths.clear();
        spec.allowed_commands = vec![spec.evaluator.command.clone()];
        spec.sweep = Some(ExperimentSweep {
            path: "src.txt".into(),
            find: "original".into(),
            replacements: vec!["shorter".into(), "longer".into()],
        });
        Ok((dir, store, spec))
    }

    #[test]
    fn bun_evaluation_requires_a_direct_review_even_for_saved_workflows() -> Result<()> {
        use pilsner_domain::{collaboration::CollaborationRole, swarm::SwarmActor};
        let (_dir, mut store, mut experiment) = sweep_fixture(16_384)?;
        experiment.evaluator.command = "bun checks/measure.ts".into();
        experiment.allowed_commands = vec![experiment.evaluator.command.clone()];
        experiment.evaluator.protected_paths = vec!["checks/measure.ts".into()];
        store.create_experiment(&experiment)?;
        let graph = serde_json::from_value(serde_json::json!({
            "id":"requires-confirmation","workspaceId":experiment.workspace_id,
            "ownerId":"local-owner","title":"Imported measurement",
            "nodes":[{"id":"measure","title":"Measure","kind":"experiment",
                "experimentId":experiment.id,"riskClass":"r1","maxAttempts":1}],
            "autoApproveThrough":1,"createdAt":"now","updatedAt":"now"
        }))?;
        store.create_swarm(&graph)?;
        let actor = SwarmActor {
            id: "local-owner".into(),
            role: CollaborationRole::Admin,
        };
        assert!(
            store
                .attach_experiment_to_swarm(&graph.id, &experiment.id, None, "fixture-host")
                .unwrap_err()
                .to_string()
                .contains("directly in Research")
        );
        assert!(
            store
                .start_swarm(&graph.id, &actor, "launch", 1, "2026-12-30T00:00:00Z")
                .unwrap_err()
                .to_string()
                .contains("directly in Research")
        );
        assert!(store.swarm_runs(&graph.id)?.is_empty());
        assert!(store.experiment_runs(&experiment.id)?.is_empty());
        Ok(())
    }

    fn sample_sweep(
        spec: &ExperimentDefinition,
        values: [&str; 3],
    ) -> Result<ExperimentSweepResult> {
        ExperimentSweepResult::from_trials(
            spec,
            "0".repeat(40),
            values
                .into_iter()
                .zip(["1", "2", "3"])
                .map(|(value, char)| ExperimentTrial {
                    value: value.into(),
                    digest: char.repeat(64),
                })
                .collect(),
        )
    }

    fn sweep_measurement(result: &ExperimentSweepResult) -> (&str, &str, &str) {
        let trial = &result.trials[result.selected];
        (&trial.value, &trial.digest, &result.source_commit)
    }

    fn keep(run: &ExperimentRun) -> ExperimentDecisionRecord {
        ExperimentDecisionRecord {
            id: id("decision"),
            run_id: run.id.clone(),
            decision: ExperimentDecision::Keep,
            reason: "Reviewed the exact trial".into(),
            actor_id: "fixture".into(),
            idempotency_key: id("receipt"),
            created_at: "now".into(),
        }
    }

    #[test]
    fn sweep_finishes_atomically_and_survives_restart() -> Result<()> {
        let (dir, mut store, spec) = sweep_fixture(4096)?;
        store.create_experiment(&spec)?;
        let now = store.now()?;
        let (run, attempt) =
            store.launch_local_experiment(&spec.id, "sweep-run", "sweep-attempt", &now)?;
        let run = store.claim_experiment_attempt(&run, &attempt.id)?.unwrap();
        let result = sample_sweep(&spec, ["20", "10", "30"])?;
        let measurement = sweep_measurement(&result);
        let mismatch = [
            ("11", measurement.1, measurement.2),
            (measurement.0, &result.trials[0].digest, measurement.2),
            (measurement.0, measurement.1, &spec.baseline_commit),
        ];
        assert!(
            store
                .finish_experiment_attempt(&run, &attempt.id, 1, Ok(measurement))
                .is_err()
        );
        for tuple in mismatch {
            assert!(
                store
                    .finish_experiment_measurement(&run, &attempt.id, 1, tuple, Some(&result))
                    .is_err()
            );
        }
        let mut invalid = result.clone();
        invalid.selected = 2;
        assert!(
            store
                .finish_experiment_measurement(
                    &run,
                    &attempt.id,
                    1,
                    sweep_measurement(&invalid),
                    Some(&invalid)
                )
                .is_err()
        );
        assert_eq!(store.experiment_run(&run.id)?, run);
        assert!(store.experiment_metrics(&run.id)?.is_empty());
        assert!(store.experiment_artifacts(&run.id)?.is_empty());
        assert!(store.finish_experiment_measurement(
            &run,
            &attempt.id,
            1,
            measurement,
            Some(&result)
        )?);
        assert!(!store.finish_experiment_measurement(
            &run,
            &attempt.id,
            1,
            measurement,
            Some(&result)
        )?);
        drop(store);
        let mut store = Store::open(&dir.path().join("host.db"))?;
        assert_eq!(store.experiment(&spec.id)?.sweep, spec.sweep);
        let actual = store.experiment_attempts(&run.id)?;
        assert_eq!(actual[0].sweep_result.as_ref(), Some(&result));
        assert_eq!(actual[0].candidate_revision.as_deref(), Some(measurement.2));
        assert_eq!(store.experiment_metrics(&run.id)?[0].value, measurement.0);
        assert_eq!(
            store.experiment_artifacts(&run.id)?[0].digest,
            measurement.1
        );
        let record = keep(&run);
        store.0.execute(
            "UPDATE experiment_attempts SET sweep_result_json=NULL WHERE id=?1",
            [&attempt.id],
        )?;
        assert!(store.decide_experiment(&record).is_err());
        store.0.execute(
            "UPDATE experiment_attempts SET sweep_result_json=?1 WHERE id=?2",
            params![serde_json::to_string(&result)?, attempt.id],
        )?;
        store.0.execute(
            "UPDATE experiment_artifacts SET digest=?1 WHERE attempt_id=?2",
            params![result.trials[0].digest, attempt.id],
        )?;
        assert!(store.decide_experiment(&record).is_err());
        store.0.execute(
            "UPDATE experiment_artifacts SET digest=?1 WHERE attempt_id=?2",
            params![measurement.1, attempt.id],
        )?;
        assert!(store.decide_experiment(&record)?.1);
        Ok(())
    }

    #[test]
    fn sweep_zero_is_reviewable_but_cannot_be_kept() -> Result<()> {
        let (_dir, mut store, spec) = sweep_fixture(4096)?;
        store.create_experiment(&spec)?;
        let now = store.now()?;
        let (run, attempt) =
            store.launch_local_experiment(&spec.id, "sweep-run", "sweep-attempt", &now)?;
        let run = store.claim_experiment_attempt(&run, &attempt.id)?.unwrap();
        let result = sample_sweep(&spec, ["20", "20", "30"])?;
        assert_eq!(result.selected, 0);
        assert!(store.finish_experiment_measurement(
            &run,
            &attempt.id,
            1,
            sweep_measurement(&result),
            Some(&result)
        )?);
        let mut record = keep(&run);
        assert!(store.decide_experiment(&record).is_err());
        record.decision = ExperimentDecision::Discard;
        assert!(store.decide_experiment(&record)?.1);
        Ok(())
    }

    #[test]
    fn sweep_evidence_budget_includes_all_trials_and_prior_evidence() -> Result<()> {
        let (_dir, mut store, mut spec) = sweep_fixture(200)?;
        store.create_experiment(&spec)?;
        let now = store.now()?;
        let (run, attempt) =
            store.launch_local_experiment(&spec.id, "sweep-run", "sweep-attempt", &now)?;
        let run = store.claim_experiment_attempt(&run, &attempt.id)?.unwrap();
        let result = sample_sweep(&spec, ["20", "10", "30"])?;
        let error = store
            .finish_experiment_measurement(
                &run,
                &attempt.id,
                1,
                sweep_measurement(&result),
                Some(&result),
            )
            .unwrap_err();
        assert!(error.to_string().contains("artifact budget"));
        assert_eq!(store.experiment_run(&run.id)?, run);
        assert!(store.experiment_artifacts(&run.id)?.is_empty());
        assert!(store.finish_experiment_attempt(&run, &attempt.id, 1, Err("bounded failure"))?);
        assert!(
            store.experiment_attempts(&run.id)?[0]
                .sweep_result
                .is_none()
        );

        spec.id = "other-sweep".into();
        spec.budget.max_artifact_bytes = 700;
        store.create_experiment(&spec)?;
        let (run, attempt) =
            store.launch_local_experiment(&spec.id, "other-run", "other-attempt", &now)?;
        let run = store.claim_experiment_attempt(&run, &attempt.id)?.unwrap();
        // Simulate persisted evidence from a previous sweep attempt.
        store.0.execute(
            "INSERT INTO experiment_attempts(id,run_id,attempt,status,sweep_result_json) VALUES('earlier',?1,2,'measured',?2)",
            params![run.id,serde_json::to_string(&result)?],
        )?;
        let error = store
            .finish_experiment_measurement(
                &run,
                &attempt.id,
                1,
                sweep_measurement(&result),
                Some(&result),
            )
            .unwrap_err();
        assert!(error.to_string().contains("artifact budget"));
        Ok(())
    }

    #[test]
    fn schema_52_upgrades_legacy_experiments_without_sweep_metadata() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("legacy.db");
        crate::schema::host_at_version(&path, 51)?;
        let db = rusqlite::Connection::open(&path)?;
        let spec = definition("legacy-workspace");
        db.execute_batch(
            "INSERT INTO projects(id,name,root,kind) VALUES('legacy-project','legacy','/legacy','directory');
            INSERT INTO workspaces(id,project_id,name,cwd,kind)
                 VALUES('legacy-workspace','legacy-project','legacy','/legacy','local');",
        )?;
        db.execute(
            "INSERT INTO experiments(id,workspace_id,owner_id,title,objective,hypothesis,
              baseline_commit,target_host_id,topology,allowed_paths_json,allowed_commands_json,
              provider_allowlist_json,budget_json,evaluator_json,created_at,updated_at)
              VALUES(?1,'legacy-workspace','owner','legacy','objective','','abc','null','local',
              '[]','[]','[]',?2,?3,'now','now')",
            params![
                spec.id,
                serde_json::to_string(&spec.budget)?,
                serde_json::to_string(&spec.evaluator)?
            ],
        )?;
        db.execute("INSERT INTO experiment_runs(id,experiment_id,status,revision,baseline_commit,attempt_count,created_at)
            VALUES('legacy-run',?1,'paused',1,'abc',1,'now')",[&spec.id])?;
        db.execute("INSERT INTO experiment_attempts(id,run_id,attempt,status,candidate_revision,metric_value)
            VALUES('legacy-attempt','legacy-run',1,'measured',?1,'10')",["a".repeat(40)])?;
        drop(db);
        let backups = dir.path().join("history");
        let mut store = Store::open_with_backups(&path, &backups)?;
        assert!(store.experiment(&spec.id)?.sweep.is_none());
        assert!(
            store.experiment_attempts("legacy-run")?[0]
                .sweep_result
                .is_none()
        );
        assert!(
            store
                .decide_experiment(&keep(&store.experiment_run("legacy-run")?))?
                .1
        );
        let backup = std::fs::read_dir(&backups)?
            .next()
            .context("schema 51 backup missing")??;
        let old = rusqlite::Connection::open_with_flags(
            backup.path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let version: i64 = old.pragma_query_value(None, "user_version", |row| row.get(0))?;
        assert_eq!(version, 51);
        assert_eq!(
            old.query_row(
                "SELECT metric_value FROM experiment_attempts WHERE id='legacy-attempt'",
                [],
                |row| row.get::<_, String>(0)
            )?,
            "10"
        );
        Ok(())
    }

    #[test]
    fn experiment_run_and_decision_are_durable_and_idempotent() -> Result<()> {
        let dir = tempdir()?;
        let mut store = Store::open(&dir.path().join("host.sqlite"))?;
        let project = store.register("/tmp/experiment-project", "Experiment", false)?;
        let workspace = store.create_workspace(
            "experiment-workspace",
            Workspace {
                id: id("wks"),
                project_id: project.id,
                name: "Experiment".into(),
                cwd: "/tmp/experiment-project".into(),
                kind: "local".into(),
                archived: false,
                background: false,
            },
        )?;
        let definition = definition(&workspace.id);
        store.create_experiment(&definition)?;
        let mut remote = definition.clone();
        remote.id = id("remote");
        remote.topology = ExperimentHostTarget::Ssh;
        store.create_experiment(&remote)?;
        assert!(
            store
                .launch_local_experiment(
                    &remote.id,
                    &id("remote-run"),
                    &id("remote-attempt"),
                    "now"
                )
                .is_err()
        );
        let listed = store.list_experiments(&workspace.id)?;
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().any(|item| item.id == definition.id));
        assert!(listed.iter().any(|item| item.id == remote.id));
        let now = store.now()?;
        let (run, attempt) =
            store.launch_local_experiment(&definition.id, &id("exprun"), &id("attempt"), "now")?;
        assert_eq!(attempt.status, "running");
        assert_eq!(run.attempt_count, 1);
        store.control_experiment(&run.id, run.revision, "pause", &now)?;
        assert!(store.workflow_attention(&now, 101)?.is_empty());
        let paused = store.experiment_run(&run.id)?;
        let run = store.control_experiment(&run.id, paused.revision, "resume", &now)?;
        let attempt = store.experiment_attempts(&run.id)?.pop().unwrap();
        let decision = ExperimentDecisionRecord {
            id: id("decision"),
            run_id: run.id.clone(),
            decision: ExperimentDecision::Keep,
            reason: "better score".into(),
            actor_id: "owner".into(),
            idempotency_key: "decision-key".into(),
            created_at: "now".into(),
        };
        assert!(store.decide_experiment(&decision).is_err());
        let push_time: i64 = store.0.query_row(
            "SELECT CAST(unixepoch('subsec')*1000 AS INTEGER)",
            [],
            |r| r.get(0),
        )?;
        let prefs = serde_json::json!({"enabled":true,"events":{"workflowReview":true}});
        store.register_mobile_push([1; 32], [1; 32], None, &[0; 32], Some(&prefs), push_time)?;
        store.set_workflow_push_transport(Some(crate::MobilePushTransport::Socket))?;
        let owned = store.claim_experiment_attempt(&run, &attempt.id)?.unwrap();
        assert!(store.claim_experiment_attempt(&run, &attempt.id)?.is_none());
        assert!(store.finish_experiment_attempt(
            &owned,
            &attempt.id,
            1,
            Ok(("2.5", &"a".repeat(64), &"b".repeat(40)))
        )?);
        assert!(!store.finish_experiment_attempt(
            &owned,
            &attempt.id,
            1,
            Err("late completion")
        )?);
        assert_eq!(store.experiment_metrics(&run.id)?.len(), 1);
        assert_eq!(store.experiment_artifacts(&run.id)?.len(), 1);
        let rows = store.workflow_attention(&now, 101)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, "experimentReview");
        assert!(
            store
                .visible_workflow_attention(&now, 1, true, false)?
                .is_empty()
        );
        assert_eq!(rows[0].run_id, run.id);
        assert_eq!(rows[0].workspace_id, workspace.id);
        assert_eq!(rows[0].subject_id, definition.id);
        assert_eq!(rows[0].title, definition.title);
        assert_eq!(rows[0].count, 1);
        let push = store.claim_mobile_push(push_time + 10_000)?.unwrap();
        assert!(store.claim_mobile_push(push_time + 10_000)?.is_none());
        assert_eq!(
            store.workflow_review_for_push(&now, &push.event)?.as_ref(),
            rows.first()
        );
        let (_, applied) = store.decide_experiment(&decision)?;
        assert!(applied);
        assert!(store.workflow_review_for_push(&now, &push.event)?.is_none());
        assert!(store.workflow_attention(&now, 101)?.is_empty());
        let (_, replayed) = store.decide_experiment(&decision)?;
        assert!(!replayed);
        let mut altered = decision.clone();
        altered.reason = "different".into();
        assert!(store.decide_experiment(&altered).is_err());
        assert_eq!(
            store.experiment_run(&run.id)?.status,
            ExperimentRunStatus::Kept
        );
        Ok(())
    }

    #[test]
    fn interrupted_experiments_reject_late_evidence_and_stop_at_the_budget() -> Result<()> {
        let dir = tempdir()?;
        let mut store = Store::open(&dir.path().join("trials.db"))?;
        let project = store.register("/tmp/experiment", "Test", false)?;
        let workspace = store.create_workspace(
            "trial-workspace",
            Workspace {
                id: id("wks"),
                project_id: project.id,
                name: "Trial".into(),
                cwd: "/tmp/experiment".into(),
                kind: "local".into(),
                archived: false,
                background: false,
            },
        )?;
        let mut spec = definition(&workspace.id);
        spec.budget.max_attempts = 2;
        store.create_experiment(&spec)?;
        let now = store.now()?;
        let (run, attempt) = store.launch_local_experiment(&spec.id, "run", "a1", &now)?;
        let metric = ExperimentMetric {
            id: id("expmetric"),
            run_id: run.id.clone(),
            attempt_id: "foreign".into(),
            name: spec.evaluator.metric_name.clone(),
            value: "1.5".into(),
            direction: spec.evaluator.direction,
            evaluator_version: spec.evaluator.version.clone(),
            created_at: now.clone(),
        };
        assert!(store.record_experiment_metric(&metric).is_err());
        let first = store.claim_experiment_attempt(&run, &attempt.id)?.unwrap();
        assert!(
            store
                .control_experiment("run", run.revision, "pause", &now)
                .is_err()
        );
        let paused = store.control_experiment("run", first.revision, "pause", &now)?;
        assert!(!store.finish_experiment_attempt(&first, "a1", 1, Err("late"))?);
        let second = store.control_experiment("run", paused.revision, "resume", &now)?;
        assert_eq!(second.attempt_count, 2);
        store.recover_experiments()?;
        let crashed = store.experiment_run("run")?;
        assert_eq!(crashed.status, ExperimentRunStatus::Crashed);
        assert!(
            store
                .control_experiment("run", crashed.revision, "retry", &now)
                .is_err()
        );
        let (next, attempt) = store.launch_local_experiment(&spec.id, "run2", "a2", &now)?;
        let evaluating = store.claim_experiment_attempt(&next, &attempt.id)?.unwrap();
        let canceled =
            store.control_experiment("run2", evaluating.revision, "emergencyStop", &now)?;
        assert!(!store.finish_experiment_attempt(
            &evaluating,
            &attempt.id,
            1,
            Ok(("1.5", &"a".repeat(64), &"b".repeat(40))),
        )?);
        assert!(store.experiment_metrics("run2")?.is_empty());
        assert!(store.experiment_artifacts("run2")?.is_empty());
        assert_eq!(
            store.experiment_run("run2")?.status,
            ExperimentRunStatus::Canceled
        );
        assert!(
            store
                .control_experiment("run2", canceled.revision, "resume", &now)
                .is_err()
        );
        assert!(
            store
                .control_experiment("run2", canceled.revision, "retry", &now)
                .is_err()
        );
        assert!(store.experiment_metrics("run")?.is_empty());
        use pilsner_domain::hub_outcome::{WorkflowKind, WorkflowNotice};
        for (id, elapsed, reason, expected) in [
            (
                "run-budget",
                spec.budget.compute_seconds + 1,
                "fixture",
                WorkflowNotice::BudgetExhausted,
            ),
            (
                "run-evaluator",
                1,
                "Evaluation failed. Verify the committed inputs, protected evaluator and host sandbox.",
                WorkflowNotice::EvaluatorBlocked,
            ),
        ] {
            let (run, attempt) = store.launch_local_experiment(&spec.id, id, id, &now)?;
            let active = store.claim_experiment_attempt(&run, &attempt.id)?.unwrap();
            assert!(store.finish_experiment_attempt(&active, &attempt.id, elapsed, Err(reason))?);
            assert_eq!(
                store.hub_workflow_notices(id, &workspace.id, WorkflowKind::Research, &now)?,
                [expected]
            );
        }
        assert!(
            store
                .hub_workflow_notices("run", &workspace.id, WorkflowKind::Research, &now)?
                .is_empty()
        );
        let mut managed = spec.clone();
        managed.id = id("exp");
        managed.evaluator.command = "pilsner:source-bytes".into();
        managed.evaluator.target_value = Some("10".into());
        store.create_experiment(&managed)?;
        let (third, _) = store.launch_local_experiment(&managed.id, "run3", "a3", &now)?;
        let mut forged = metric;
        forged.run_id = third.id.clone();
        forged.attempt_id = "a3".into();
        assert!(store.record_experiment_metric(&forged).is_err());
        let claimed = store.claim_experiment_attempt(&third, "a3")?.unwrap();
        assert!(store.finish_experiment_attempt(
            &claimed,
            "a3",
            1,
            Ok(("1.5", &"a".repeat(64), &"b".repeat(40)))
        )?);
        let mut decision = ExperimentDecisionRecord {
            id: id("decision"),
            run_id: third.id.clone(),
            decision: ExperimentDecision::Keep,
            reason: "reviewed".into(),
            actor_id: "owner".into(),
            idempotency_key: id("receipt"),
            created_at: now,
        };
        assert!(store.decide_experiment(&decision).is_err());
        decision.decision = ExperimentDecision::Discard;
        assert!(store.decide_experiment(&decision)?.1);
        Ok(())
    }

    #[test]
    fn remote_dispatch_envelope_is_versioned_and_requires_target_host() -> Result<()> {
        let dir = tempdir()?;
        let mut store = Store::open(&dir.path().join("host.sqlite"))?;
        let project = store.register("/tmp/remote-experiment-project", "Experiment", false)?;
        let workspace = store.create_workspace(
            "remote-experiment-workspace",
            Workspace {
                id: id("wks"),
                project_id: project.id,
                name: "Remote experiment".into(),
                cwd: "/tmp/remote-experiment-project".into(),
                kind: "local".into(),
                archived: false,
                background: false,
            },
        )?;
        let mut remote = definition(&workspace.id);
        remote.topology = ExperimentHostTarget::Ssh;
        remote.target_host_id = Some("host_ssh_1".into());
        store.create_experiment(&remote)?;
        let request =
            store.prepare_remote_experiment_dispatch(&remote.id, "run_1", "dispatch_1")?;
        assert_eq!(
            request.protocol,
            pilsner_domain::experiment::EXPERIMENT_DISPATCH_PROTOCOL_V1
        );
        assert_eq!(request.target_host_id, "host_ssh_1");
        assert_eq!(request.baseline_commit, remote.baseline_commit);
        assert!(request.validate().is_ok());

        let mut missing_host = remote;
        missing_host.id = id("missing-host");
        missing_host.target_host_id = None;
        store.create_experiment(&missing_host)?;
        assert!(
            store
                .prepare_remote_experiment_dispatch(&missing_host.id, "run_2", "dispatch_2")
                .is_err()
        );
        Ok(())
    }
}
