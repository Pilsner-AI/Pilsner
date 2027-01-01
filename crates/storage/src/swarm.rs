//! Durable DAG swarm definitions and runs.

use super::Store;
use anyhow::{Context, Result, ensure};
use pilsner_domain::experiment::ExperimentHostTarget;
use pilsner_domain::swarm::{
    HubMeasurement, SwarmApproval, SwarmArtifact, SwarmAttempt, SwarmDefinition, SwarmEvaluation,
    SwarmNode, SwarmPolicy, SwarmRun, SwarmRunStatus,
};
use rusqlite::OptionalExtension;
use rusqlite::params;
mod scheduler;
pub use scheduler::{PairedAgentOutcome, PairedAgentReceipt, PairedAgentRequest, PairedAgentStage};

impl Store {
    pub fn attach_experiment_to_swarm(
        &mut self,
        swarm_id: &str,
        experiment_id: &str,
        requested_node_id: Option<&str>,
        destination: &str,
    ) -> Result<String> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.0,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        scheduler::ensure_no_live_run(&tx, swarm_id)?;
        let experiment = self.experiment(experiment_id)?;
        let swarm_workspace = self.swarm_workspace(swarm_id)?;
        ensure!(
            experiment.workspace_id == swarm_workspace,
            "experiment and swarm must share a workspace"
        );
        ensure!(
            !experiment
                .evaluator
                .command
                .starts_with(pilsner_domain::experiment::BUN_EVALUATOR_PREFIX),
            "confirm and run the Bun evaluator directly in Research"
        );
        let node_id = requested_node_id
            .map(str::to_owned)
            .unwrap_or_else(|| format!("experiment-{}", experiment_id.trim_start_matches("exp_")));
        let existing: Option<(Option<String>, String, bool)> = tx
            .query_row(
                "SELECT host_id,topology,(paired_measurement_json IS NOT NULL OR paired_agent_json IS NOT NULL) FROM swarm_nodes WHERE swarm_id=?1 AND id=?2",
                params![swarm_id, node_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let target = experiment.target_host_id.as_deref();
        let local_host = if target == Some(destination)
            && experiment.topology == ExperimentHostTarget::Local
            && self
                .swarm_policy(swarm_id)?
                .host_allowlist
                .iter()
                .any(|host| host == destination)
        {
            Some(destination)
        } else {
            None
        };
        if let Some((existing_host, topology, paired)) = existing {
            ensure!(
                !paired && topology != "hub",
                "cannot replace a paired or Hub swarm placement with a local experiment"
            );
            ensure!(
                target
                    .zip(existing_host.as_deref())
                    .is_none_or(|(expected, actual)| expected == actual)
                    && (local_host.is_none() || topology == "local"),
                "experiment and swarm node must share a destination host"
            );
            tx.execute(
                "UPDATE swarm_nodes SET title=?1,kind='experiment',experiment_id=?2,host_id=COALESCE(host_id,?3) WHERE swarm_id=?4 AND id=?5",
                params![experiment.title, experiment_id, local_host, swarm_id, node_id],
            )?;
        } else {
            tx.execute(
                "INSERT INTO swarm_nodes(id,swarm_id,title,kind,risk_class,depends_on_json,max_attempts,agent_id,host_id,required_artifacts_json,topology,provider,experiment_id)
                 VALUES(?1,?2,?3,'experiment','r1','[]',3,NULL,?4,'[]','local',NULL,?5)",
                params![node_id, swarm_id, experiment.title, local_host, experiment_id],
            )?;
        }
        self.swarm_definition(swarm_id)?.validate()?;
        tx.commit()?;
        Ok(node_id)
    }

    pub fn swarm_definition(&self, swarm_id: &str) -> Result<SwarmDefinition> {
        let workspace_id = self.swarm_workspace(swarm_id)?;
        self.list_swarms(&workspace_id)?
            .into_iter()
            .find(|swarm| swarm.id == swarm_id)
            .context("swarm not found")
    }

    pub fn swarm_workspace(&self, swarm_id: &str) -> Result<String> {
        Ok(self.0.query_row(
            "SELECT workspace_id FROM swarms WHERE id=?1",
            [swarm_id],
            |row| row.get(0),
        )?)
    }

    pub fn create_swarm(&mut self, definition: &SwarmDefinition) -> Result<SwarmDefinition> {
        self.insert_swarm(definition, None)
    }

    pub fn create_paired_swarm_draft(
        &mut self,
        definition: &SwarmDefinition,
        receipt: &serde_json::Value,
    ) -> Result<SwarmDefinition> {
        let saved: Option<String> = self.0.query_row(
            "SELECT detail_json FROM swarm_audit WHERE swarm_id=?1 AND action='draft.create.paired' AND actor_id=?2",
            params![definition.id, definition.owner_id],
            |row| row.get(0),
        ).optional()?;
        if let Some(saved) = saved {
            let saved: serde_json::Value = serde_json::from_str(&saved)?;
            anyhow::ensure!(
                saved["review"] == *receipt,
                "paired swarm draft key already used for another review"
            );
            return Ok(serde_json::from_value(saved["swarm"].clone())?);
        }
        self.insert_swarm(definition, Some(receipt))
    }

    fn insert_swarm(
        &mut self,
        definition: &SwarmDefinition,
        receipt: Option<&serde_json::Value>,
    ) -> Result<SwarmDefinition> {
        definition.validate()?;
        let tx = self.0.transaction()?;
        tx.execute(
            "INSERT INTO swarms(id,workspace_id,owner_id,title,budget_json,policy_json,evaluator_required,created_at,updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?8)",
            params![
                definition.id,
                definition.workspace_id,
                definition.owner_id,
                definition.title,
                serde_json::to_string(&definition.budget)?,
                serde_json::json!({"autoApproveThrough": definition.auto_approve_through,
                    "readOnlyReview": definition.read_only_review}).to_string(),
                definition.evaluator_required,
                definition.created_at,
            ],
        )?;
        for node in &definition.nodes {
            tx.execute(
                "INSERT INTO swarm_nodes(id,swarm_id,title,kind,risk_class,depends_on_json,max_attempts,agent_id,host_id,required_artifacts_json,topology,provider,experiment_id,prompt,reserved_cents,paired_measurement_json,paired_agent_json)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
                params![
                    node.id,
                    definition.id,
                    node.title,
                    serde_json::to_string(&node.kind)?.trim_matches('"'),
                    serde_json::to_string(&node.risk_class)?.trim_matches('"'),
                    serde_json::to_string(&node.depends_on)?,
                    node.max_attempts,
                    node.agent_id,
                    node.host_id,
                    serde_json::to_string(&node.required_artifacts)?,
                    serde_json::to_string(&node.topology)?.trim_matches('"'),
                    node.provider,
                    node.experiment_id,
                    node.prompt,
                    node.reserved_cents as i64,
                    node.paired_measurement.as_ref().map(serde_json::to_string).transpose()?,
                    node.paired_agent.as_ref().map(serde_json::to_string).transpose()?,
                ],
            )?;
            if let Some(offer) = &node.hub_measurement {
                tx.execute(
                    "INSERT INTO swarm_audit(id,swarm_id,action,actor_id,detail_json,at)
                     VALUES(?1,?2,'hub.measurement.offer',?3,?4,?5)",
                    params![
                        pilsner_domain::id("swarmaudit"),
                        definition.id,
                        definition.owner_id,
                        serde_json::json!({"nodeId":node.id, "offer":offer}).to_string(),
                        definition.created_at
                    ],
                )?;
            }
        }
        tx.execute(
            "INSERT INTO swarm_policies(swarm_id,policy_json) VALUES(?1,?2)",
            params![
                definition.id,
                serde_json::to_string(&SwarmPolicy::default())?
            ],
        )?;
        if let Some(receipt) = receipt {
            tx.execute(
                "INSERT INTO swarm_audit(id,swarm_id,action,actor_id,detail_json,at) VALUES(?1,?2,'draft.create.paired',?3,?4,?5)",
                params![pilsner_domain::id("swarmaudit"), definition.id, definition.owner_id,
                    serde_json::json!({"review":receipt, "swarm":definition}).to_string(), definition.created_at],
            )?;
        }
        tx.commit()?;
        Ok(definition.clone())
    }

    pub fn list_swarms(&self, workspace_id: &str) -> Result<Vec<SwarmDefinition>> {
        let mut statement = self.0.prepare(
            "SELECT id,workspace_id,owner_id,title,budget_json,policy_json,evaluator_required,created_at,updated_at
             FROM swarms WHERE workspace_id=?1 ORDER BY updated_at DESC, id",
        )?;
        let rows = statement.query_map([workspace_id], |row| {
            let id: String = row.get(0)?;
            let budget: String = row.get(4)?;
            let policy: String = row.get(5)?;
            Ok((
                id,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                budget,
                policy,
                row.get::<_, bool>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
            ))
        })?;
        let mut result = Vec::new();
        for row in rows {
            let (id, workspace, owner, title, budget, policy, evaluator, created, updated) = row?;
            let policy: serde_json::Value = serde_json::from_str(&policy)?;
            result.push(SwarmDefinition {
                read_only_review: serde_json::from_value(policy["readOnlyReview"].clone())?,
                nodes: self.swarm_nodes(&id)?,
                id,
                workspace_id: workspace,
                owner_id: owner,
                title,
                budget: serde_json::from_str(&budget)?,
                auto_approve_through: policy["autoApproveThrough"].as_u64().unwrap_or(2) as u8,
                evaluator_required: evaluator,
                created_at: created,
                updated_at: updated,
            });
        }
        Ok(result)
    }

    fn swarm_nodes(&self, swarm_id: &str) -> Result<Vec<SwarmNode>> {
        let mut statement = self.0.prepare(
            "SELECT id,title,kind,risk_class,depends_on_json,max_attempts,agent_id,host_id,required_artifacts_json,topology,provider,experiment_id,prompt,reserved_cents,paired_measurement_json,paired_agent_json
             FROM swarm_nodes WHERE swarm_id=?1 ORDER BY rowid",
        )?;
        let rows = statement.query_map([swarm_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, u8>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, Option<String>>(11)?,
                row.get::<_, Option<String>>(12)?,
                row.get::<_, u32>(13)? as u64,
                row.get::<_, Option<String>>(14)?,
                row.get::<_, Option<String>>(15)?,
            ))
        })?;
        let mut nodes = Vec::new();
        for row in rows {
            let (
                id,
                title,
                kind,
                risk,
                dependencies,
                attempts,
                agent,
                host,
                artifacts,
                topology,
                provider,
                experiment_id,
                prompt,
                reserved_cents,
                paired_measurement,
                paired_agent,
            ) = row?;
            let offer: Option<String> = if topology == "hub" {
                self.0
                    .query_row(
                        "SELECT json_extract(detail_json,'$.offer') FROM swarm_audit
                 WHERE swarm_id=?1 AND action='hub.measurement.offer'
                   AND json_extract(detail_json,'$.nodeId')=?2",
                        params![swarm_id, id],
                        |row| row.get(0),
                    )
                    .optional()?
            } else {
                None
            };
            nodes.push(SwarmNode {
                hub_measurement: offer
                    .as_deref()
                    .map(serde_json::from_str::<HubMeasurement>)
                    .transpose()?,
                id,
                title,
                kind: serde_json::from_value(serde_json::Value::String(kind))?,
                risk_class: serde_json::from_value(serde_json::Value::String(risk))?,
                depends_on: serde_json::from_str(&dependencies)?,
                max_attempts: attempts,
                agent_id: agent,
                host_id: host,
                required_artifacts: serde_json::from_str(&artifacts)?,
                topology: serde_json::from_value(serde_json::Value::String(topology))?,
                provider,
                experiment_id,
                prompt,
                reserved_cents,
                paired_agent: paired_agent
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()?,
                paired_measurement: paired_measurement
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()?,
            });
        }
        Ok(nodes)
    }

    pub fn create_swarm_run(&mut self, run: &SwarmRun) -> Result<SwarmRun> {
        self.0.execute(
            "INSERT INTO swarm_runs(id,swarm_id,status,revision,started_at,finished_at,spent_seconds,spent_cents,active_children,created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                run.id,
                run.swarm_id,
                serde_json::to_string(&run.status)?.trim_matches('"'),
                run.revision,
                run.started_at,
                run.finished_at,
                run.spent_seconds as i64,
                run.spent_cents as i64,
                run.active_children,
                run.created_at,
            ],
        )?;
        Ok(run.clone())
    }

    pub fn swarm_runs(&self, swarm_id: &str) -> Result<Vec<SwarmRun>> {
        let mut statement = self.0.prepare(
            "SELECT id,swarm_id,status,revision,started_at,finished_at,spent_seconds,spent_cents,active_children,created_at
             FROM swarm_runs WHERE swarm_id=?1 ORDER BY created_at DESC, id",
        )?;
        Ok(statement
            .query_map([swarm_id], |row| {
                let status: String = row.get(2)?;
                Ok(SwarmRun {
                    id: row.get(0)?,
                    swarm_id: row.get(1)?,
                    status: serde_json::from_value(serde_json::Value::String(status))
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    revision: row.get(3)?,
                    started_at: row.get(4)?,
                    finished_at: row.get(5)?,
                    spent_seconds: row.get::<_, i64>(6)? as u64,
                    spent_cents: row.get::<_, i64>(7)? as u64,
                    active_children: row.get(8)?,
                    created_at: row.get(9)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_swarm_status(&mut self, swarm_id: &str, status: SwarmRunStatus) -> Result<SwarmRun> {
        let run = self
            .swarm_runs(swarm_id)?
            .into_iter()
            .next()
            .context("swarm run not found")?;
        self.refuse_legacy_swarm_mutation(&run.id)?;
        anyhow::ensure!(!run.status.is_terminal(), "swarm run is terminal");
        let status_text = serde_json::to_string(&status)?.trim_matches('"').to_owned();
        self.0.execute(
            "UPDATE swarm_runs SET status=?, revision=revision+1 WHERE id=?",
            rusqlite::params![status_text, run.id],
        )?;
        self.swarm_runs(swarm_id)?
            .into_iter()
            .next()
            .context("swarm run not found")
    }

    pub fn swarm_policy(&self, swarm_id: &str) -> Result<SwarmPolicy> {
        let value: Option<String> = self
            .0
            .query_row(
                "SELECT policy_json FROM swarm_policies WHERE swarm_id=?1",
                [swarm_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value
            .map(|value| serde_json::from_str(&value))
            .transpose()?
            .unwrap_or_default())
    }

    pub fn set_swarm_policy(
        &mut self,
        swarm_id: &str,
        policy: &SwarmPolicy,
    ) -> Result<SwarmPolicy> {
        anyhow::ensure!(
            !policy.allow_parent_review && !self.swarm_policy(swarm_id)?.allow_parent_review,
            "use the admin-authorized swarm policy update"
        );
        let tx = self.0.transaction()?;
        scheduler::ensure_no_live_run(&tx, swarm_id)?;
        policy.validate()?;
        tx.execute(
            "INSERT INTO swarm_policies(swarm_id,policy_json,revision) VALUES(?1,?2,1)
             ON CONFLICT(swarm_id) DO UPDATE SET policy_json=excluded.policy_json, revision=revision+1",
            params![swarm_id, serde_json::to_string(policy)?],
        )?;
        tx.commit()?;
        Ok(policy.clone())
    }

    pub fn swarm_attempts(&self, run_id: &str) -> Result<Vec<SwarmAttempt>> {
        let mut statement = self.0.prepare(
            "SELECT id,run_id,node_id,attempt,status,failure_reason,started_at,finished_at
             FROM swarm_attempts WHERE run_id=?1 ORDER BY node_id,attempt",
        )?;
        Ok(statement
            .query_map([run_id], |row| {
                Ok(SwarmAttempt {
                    id: row.get(0)?,
                    run_id: row.get(1)?,
                    node_id: row.get(2)?,
                    attempt: row.get(3)?,
                    status: row.get(4)?,
                    failure_reason: row.get(5)?,
                    started_at: row.get(6)?,
                    finished_at: row.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn create_swarm_attempt(&mut self, attempt: &SwarmAttempt) -> Result<SwarmAttempt> {
        self.refuse_legacy_swarm_mutation(&attempt.run_id)?;
        self.0.execute(
            "INSERT INTO swarm_attempts(id,run_id,node_id,attempt,status,failure_reason,started_at,finished_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![attempt.id, attempt.run_id, attempt.node_id, attempt.attempt, attempt.status,
                attempt.failure_reason, attempt.started_at, attempt.finished_at],
        )?;
        Ok(attempt.clone())
    }

    pub fn create_swarm_approval(&mut self, approval: &SwarmApproval) -> Result<SwarmApproval> {
        self.refuse_legacy_swarm_mutation(&approval.run_id)?;
        self.0.execute(
            "INSERT INTO swarm_approvals(id,run_id,node_id,risk_class,action,requested_scope,status,actor_id,reason,expires_at,created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![approval.id, approval.run_id, approval.node_id,
                serde_json::to_string(&approval.risk_class)?.trim_matches('"'), approval.action,
                approval.requested_scope, approval.status, approval.actor_id, approval.reason,
                approval.expires_at, approval.created_at],
        )?;
        Ok(approval.clone())
    }

    pub fn swarm_approvals(&self, run_id: &str) -> Result<Vec<SwarmApproval>> {
        let mut statement = self.0.prepare(
            "SELECT id,run_id,node_id,risk_class,action,requested_scope,status,actor_id,reason,expires_at,created_at
             FROM swarm_approvals WHERE run_id=?1 ORDER BY created_at,id",
        )?;
        Ok(statement
            .query_map([run_id], |row| {
                let risk: String = row.get(3)?;
                Ok(SwarmApproval {
                    id: row.get(0)?,
                    run_id: row.get(1)?,
                    node_id: row.get(2)?,
                    risk_class: serde_json::from_value(serde_json::Value::String(risk))
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    action: row.get(4)?,
                    requested_scope: row.get(5)?,
                    status: row.get(6)?,
                    actor_id: row.get(7)?,
                    reason: row.get(8)?,
                    expires_at: row.get(9)?,
                    created_at: row.get(10)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn decide_swarm_approval(
        &mut self,
        approval_id: &str,
        status: &str,
        actor_id: &str,
        reason: &str,
    ) -> Result<()> {
        anyhow::ensure!(
            matches!(status, "approved" | "rejected"),
            "invalid approval decision"
        );
        let changed = self.0.execute(
            "UPDATE swarm_approvals SET status=?1,actor_id=?2,reason=?3 WHERE id=?4 AND status='pending' AND attempt_id IS NULL",
            params![status, actor_id, reason, approval_id],
        )?;
        anyhow::ensure!(changed == 1, "approval is stale or already decided");
        Ok(())
    }

    pub fn swarm_approval_workspace(&self, approval_id: &str) -> Result<String> {
        Ok(self.0.query_row(
            "SELECT s.workspace_id FROM swarm_approvals a JOIN swarm_runs r ON r.id=a.run_id JOIN swarms s ON s.id=r.swarm_id WHERE a.id=?1",
            [approval_id],
            |row| row.get(0),
        )?)
    }

    pub fn create_swarm_evaluation(
        &mut self,
        evaluation: &SwarmEvaluation,
    ) -> Result<SwarmEvaluation> {
        self.refuse_legacy_swarm_mutation(&evaluation.run_id)?;
        self.0.execute(
            "INSERT INTO swarm_evaluations(id,run_id,node_id,rubric,score,passed,blocking,reason,created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![evaluation.id, evaluation.run_id, evaluation.node_id, evaluation.rubric,
                evaluation.score, evaluation.passed, evaluation.blocking, evaluation.reason, evaluation.created_at],
        )?;
        Ok(evaluation.clone())
    }

    pub fn swarm_evaluations(&self, run_id: &str) -> Result<Vec<SwarmEvaluation>> {
        let mut statement = self.0.prepare(
            "SELECT id,run_id,node_id,rubric,score,passed,blocking,reason,created_at
             FROM swarm_evaluations WHERE run_id=?1 ORDER BY created_at,id",
        )?;
        Ok(statement
            .query_map([run_id], evaluation_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn create_swarm_artifact(&mut self, artifact: &SwarmArtifact) -> Result<SwarmArtifact> {
        self.refuse_legacy_swarm_mutation(&artifact.run_id)?;
        self.0.execute(
            "INSERT INTO swarm_artifacts(id,run_id,node_id,kind,title,digest,provenance,created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                artifact.id,
                artifact.run_id,
                artifact.node_id,
                artifact.kind,
                artifact.title,
                artifact.digest,
                artifact.provenance,
                artifact.created_at
            ],
        )?;
        Ok(artifact.clone())
    }

    pub fn swarm_artifacts(&self, run_id: &str) -> Result<Vec<SwarmArtifact>> {
        let mut statement = self.0.prepare(
            "SELECT id,run_id,node_id,kind,title,digest,provenance,created_at,content
             FROM swarm_artifacts WHERE run_id=?1 ORDER BY created_at,id",
        )?;
        Ok(statement
            .query_map([run_id], artifact_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn refuse_legacy_swarm_mutation(&self, run_id: &str) -> Result<()> {
        let managed: bool = self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM swarm_schedules WHERE run_id=?1)",
            [run_id],
            |row| row.get(0),
        )?;
        anyhow::ensure!(!managed, "swarm run requires a scoped scheduler operation");
        Ok(())
    }
}

pub(super) fn evaluation_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SwarmEvaluation> {
    Ok(SwarmEvaluation {
        id: row.get(0)?,
        run_id: row.get(1)?,
        node_id: row.get(2)?,
        rubric: row.get(3)?,
        score: row.get(4)?,
        passed: row.get(5)?,
        blocking: row.get(6)?,
        reason: row.get(7)?,
        created_at: row.get(8)?,
    })
}

pub(super) fn artifact_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SwarmArtifact> {
    Ok(SwarmArtifact {
        id: row.get(0)?,
        run_id: row.get(1)?,
        node_id: row.get(2)?,
        kind: row.get(3)?,
        title: row.get(4)?,
        digest: row.get(5)?,
        provenance: row.get(6)?,
        created_at: row.get(7)?,
        content: row.get(8)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilsner_domain::swarm::{
        SwarmApproval, SwarmArtifact, SwarmAttempt, SwarmBudget, SwarmEvaluation, SwarmNodeKind,
        SwarmRiskClass, SwarmTopology,
    };
    use pilsner_domain::{Workspace, id};
    use tempfile::tempdir;

    #[test]
    fn swarm_definition_and_run_round_trip() -> Result<()> {
        let dir = tempdir()?;
        let mut store = Store::open(&dir.path().join("host.sqlite"))?;
        let project = store.register("/tmp/swarm-project", "Swarm", false)?;
        let workspace = store.create_workspace(
            "workspace-create",
            Workspace {
                id: id("wks"),
                project_id: project.id,
                name: "Swarm".into(),
                cwd: "/tmp/swarm-project".into(),
                kind: "local".into(),
                archived: false,
                background: false,
            },
        )?;
        let definition = SwarmDefinition {
            id: id("swarm"),
            read_only_review: None,
            workspace_id: workspace.id.clone(),
            owner_id: "owner".into(),
            title: "Ship".into(),
            nodes: vec![SwarmNode {
                id: "analyze".into(),
                title: "Analyze".into(),
                kind: SwarmNodeKind::Analysis,
                depends_on: vec![],
                risk_class: SwarmRiskClass::R0,
                max_attempts: 3,
                agent_id: None,
                host_id: None,
                required_artifacts: vec!["summary".into()],
                topology: SwarmTopology::Local,
                provider: None,
                experiment_id: None,
                paired_measurement: None,
                hub_measurement: None,
                paired_agent: None,
                prompt: None,
                reserved_cents: 0,
            }],
            budget: SwarmBudget::default(),
            auto_approve_through: 2,
            evaluator_required: true,
            created_at: "2026-12-28T00:00:00Z".into(),
            updated_at: "2026-12-28T00:00:00Z".into(),
        };
        store.create_swarm(&definition)?;
        assert_eq!(store.list_swarms(&workspace.id)?, vec![definition.clone()]);
        let run = SwarmRun {
            id: id("run"),
            swarm_id: definition.id,
            status: SwarmRunStatus::Queued,
            revision: 1,
            started_at: None,
            finished_at: None,
            spent_seconds: 0,
            spent_cents: 0,
            active_children: 0,
            created_at: "2026-12-28T00:00:00Z".into(),
        };
        store.create_swarm_run(&run)?;
        assert_eq!(store.swarm_runs(&run.swarm_id)?, vec![run.clone()]);
        let attempt = SwarmAttempt {
            id: id("attempt"),
            run_id: run.id.clone(),
            node_id: "analyze".into(),
            attempt: 1,
            status: "running".into(),
            failure_reason: None,
            started_at: Some("now".into()),
            finished_at: None,
        };
        store.create_swarm_attempt(&attempt)?;
        assert_eq!(store.swarm_attempts(&run.id)?, vec![attempt]);
        let approval = SwarmApproval {
            id: id("approval"),
            run_id: run.id.clone(),
            node_id: "analyze".into(),
            risk_class: SwarmRiskClass::R3,
            action: "deploy".into(),
            requested_scope: "production".into(),
            status: "pending".into(),
            actor_id: None,
            reason: None,
            expires_at: "later".into(),
            created_at: "now".into(),
        };
        store.create_swarm_approval(&approval)?;
        store.decide_swarm_approval(&approval.id, "approved", "owner", "reviewed")?;
        assert_eq!(store.swarm_approvals(&run.id)?[0].status, "approved");
        let evaluation = SwarmEvaluation {
            id: id("evaluation"),
            run_id: run.id.clone(),
            node_id: "analyze".into(),
            rubric: "quality".into(),
            score: Some(95),
            passed: true,
            blocking: true,
            reason: None,
            created_at: "now".into(),
        };
        store.create_swarm_evaluation(&evaluation)?;
        assert_eq!(store.swarm_evaluations(&run.id)?, vec![evaluation]);
        let artifact = SwarmArtifact {
            id: id("artifact"),
            run_id: run.id.clone(),
            node_id: "analyze".into(),
            kind: "summary".into(),
            title: "Summary".into(),
            digest: "sha256".into(),
            provenance: "analyze".into(),
            created_at: "now".into(),
            content: None,
        };
        store.create_swarm_artifact(&artifact)?;
        assert_eq!(store.swarm_artifacts(&run.id)?, vec![artifact]);
        Ok(())
    }
}
