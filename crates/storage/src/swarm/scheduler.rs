use super::Store;
use crate::swarm_receipt::EVALUATION_OVERRIDES;
use anyhow::{Context, Result, ensure};
use pilsner_domain::{collaboration::CollaborationRole, id, swarm::*};
use rusqlite::{
    Connection, OptionalExtension, Transaction, TransactionBehavior::Immediate, params,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::ops::ControlFlow;

mod paired_agent;
pub use paired_agent::{
    PairedAgentOutcome, PairedAgentReceipt, PairedAgentRequest, PairedAgentStage,
};
mod parent_review;
mod recovery;
#[cfg(test)]
mod tests;
struct Schedule {
    run: SwarmRun,
    graph: SwarmDefinition,
    policy: SwarmPolicy,
    policy_revision: i64,
    starter: String,
    deadline: i64,
}

// A schedule is local authority over a fixed definition, never a device grant.
enum StartBinding<'a> {
    Local,
    Paired(&'a str),
    Agent(&'a PairedAgentRequest),
    Schedule(&'a str),
}

#[derive(Clone)]
struct Attempt {
    item: SwarmAttempt,
    worker: Option<String>,
    reserved: u64,
    retryable: bool,
    handoff: Option<String>,
}

impl Attempt {
    fn can_retry(&self, node: &SwarmNode) -> bool {
        self.item.status == "failed" && self.retryable && self.item.attempt < node.max_attempts
    }
}

impl Store {
    pub fn check_swarm_handoff_run(
        &self,
        workspace: &str,
        swarm: &str,
        run: &str,
        revision: i64,
    ) -> Result<()> {
        let matches: bool = self.0.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM swarm_runs r JOIN swarms g ON g.id=r.swarm_id
                WHERE r.id=?1 AND g.id=?2 AND g.workspace_id=?3 AND r.revision=?4
            )",
            params![run, swarm, workspace, revision],
            |r| r.get(0),
        )?;
        ensure!(matches, "swarm run is stale or not in this workspace");
        Ok(())
    }

    pub fn paired_swarm_handoffs(&self, run: &str) -> Result<(Vec<SwarmHandoffStatus>, bool)> {
        const LIMIT: usize = 64;
        let mut stmt = self.0.prepare_cached(
            "SELECT node_id,id,status,started_at FROM swarm_attempts
             WHERE run_id=?1 AND handoff_actor_id IS NOT NULL AND started_at IS NOT NULL
               AND unixepoch(started_at) IS NOT NULL
               AND status IN ('waiting_evidence','completed','failed','canceled')
             ORDER BY node_id,attempt LIMIT 65",
        )?;
        let mut rows = stmt.query([run])?;
        let mut handoffs = Vec::new();
        while let Some(row) = rows.next()? {
            let stage = match row.get_ref(2)?.as_str()? {
                "waiting_evidence" => SwarmHandoffStage::WaitingEvidence,
                "completed" => SwarmHandoffStage::Completed,
                "failed" => SwarmHandoffStage::Failed,
                "canceled" => SwarmHandoffStage::Canceled,
                _ => continue,
            };
            let node_id: String = row.get(0)?;
            let attempt_id: String = row.get(1)?;
            let handed_off_at: String = row.get(3)?;
            if !swarm_identifier(&node_id)
                || !swarm_identifier(&attempt_id)
                || handed_off_at.len() > 40
                || !handed_off_at
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b"TtZz:-+.".contains(&b))
            {
                continue;
            }
            handoffs.push(SwarmHandoffStatus {
                node_id,
                attempt_id,
                stage,
                handed_off_at,
            });
        }
        let has_more = handoffs.len() > LIMIT;
        handoffs.truncate(LIMIT);
        Ok((handoffs, has_more))
    }

    /// Only the latest attempt counts. A failed charge or a terminal run cannot be retried.
    pub fn retryable_swarm_nodes(&self, run_id: &str) -> Result<Vec<String>> {
        let schedule = load(&self.0, run_id)?;
        if schedule.run.status != SwarmRunStatus::Running {
            return Ok(Vec::new());
        }
        let latest = attempts(&self.0, run_id)?;
        Ok(schedule
            .graph
            .nodes
            .iter()
            .filter(|node| {
                latest
                    .get(&node.id)
                    .is_some_and(|attempt| attempt.can_retry(node))
            })
            .map(|node| node.id.clone())
            .collect())
    }

    /// The template remains immutable. The selected run carries its effective assignment.
    pub fn swarm_run_definition(&self, run_id: &str) -> Result<Option<SwarmDefinition>> {
        self.0
            .query_row(
                "SELECT definition_json FROM swarm_schedules WHERE run_id=?1",
                [run_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .map(|graph| Ok(serde_json::from_str(&graph)?))
            .transpose()
    }

    pub fn reassign_swarm_attempt(
        &mut self,
        run_id: &str,
        change: &SwarmReassignment,
        actor: &SwarmActor,
        now: &str,
    ) -> Result<SwarmRun> {
        editor(actor)?;
        ensure!(
            actor.role.can_manage_members(),
            "swarm reassignment requires the workspace owner or admin"
        );
        ensure!(
            swarm_identifier(&change.agent_id),
            "invalid replacement agent identity"
        );
        reason(&change.reason)?;
        let tx = self.0.transaction_with_behavior(Immediate)?;
        let mut schedule = load(&tx, run_id)?;
        ensure!(
            !schedule.graph.is_change_review(),
            "review assignments are fixed"
        );
        ensure!(
            paired_agent::request_by_run(&tx, run_id)?.is_none(),
            "a paired agent offer has a fixed assignment"
        );
        check_revision(
            &schedule,
            change.expected_run_revision,
            change.expected_policy_revision,
        )?;
        ensure!(
            matches!(
                schedule.run.status,
                SwarmRunStatus::Running | SwarmRunStatus::Paused
            ),
            "swarm run is terminal"
        );
        ensure!(
            epoch(&tx, now)? < schedule.deadline,
            "swarm wall-clock budget expired"
        );
        let attempt = ready_attempt(&tx, &schedule, &change.attempt_id)?;
        ensure!(
            attempt.worker.is_none()
                && attempt.item.started_at.is_none()
                && attempt.reserved == 0
                && attempt.handoff.is_none(),
            "swarm attempt already has an owner"
        );
        let mut replacement = node(&schedule, &attempt.item.node_id)?.clone();
        ensure!(
            replacement.topology == SwarmTopology::Local
                && replacement.experiment_id.is_none()
                && replacement.provider.is_some()
                && replacement.prompt.is_some()
                && matches!(
                    replacement.kind,
                    SwarmNodeKind::Analysis
                        | SwarmNodeKind::Coding
                        | SwarmNodeKind::Testing
                        | SwarmNodeKind::Review
                        | SwarmNodeKind::Provider
                        | SwarmNodeKind::Evaluation
                ),
            "only a queued agent turn can be reassigned"
        );
        let previous = replacement
            .agent_id
            .replace(change.agent_id.clone())
            .context("swarm node has no assigned agent")?;
        ensure!(
            previous != change.agent_id,
            "replacement must differ from the selected agent"
        );
        validate_target(
            &tx,
            &schedule.graph.workspace_id,
            &schedule.policy,
            &replacement,
        )?;
        let previous_approval = tx.query_row(
            "UPDATE swarm_approvals SET status='canceled',attempt_id=NULL WHERE attempt_id=?1 RETURNING id",
            [&change.attempt_id], |row| row.get::<_, String>(0),
        ).optional()?;
        let approval = if approval_required(&schedule, &replacement) || previous_approval.is_some()
        {
            tx.execute(
                "UPDATE swarm_attempts SET status='waiting_approval' WHERE id=?1",
                [&change.attempt_id],
            )?;
            Some(queue_approval(
                &tx,
                &schedule,
                &replacement,
                &change.attempt_id,
                Some(&actor.id),
                now,
            )?)
        } else {
            None
        };
        let index = schedule
            .graph
            .nodes
            .iter()
            .position(|target| target.id == replacement.id)
            .context("missing frozen node")?;
        schedule.graph.nodes[index] = replacement;
        tx.execute(
            "UPDATE swarm_schedules SET definition_json=?1 WHERE run_id=?2",
            params![serde_json::to_string(&schedule.graph)?, run_id],
        )?;
        audit(
            &tx,
            &schedule,
            "reassign",
            &actor.id,
            json!({"nodeId":attempt.item.node_id,"attemptId":change.attempt_id,"previousAgentId":previous,
            "agentId":change.agent_id,"reason":change.reason,"previousApprovalId":previous_approval,"approvalId":approval}),
            now,
        )?;
        bump(&tx, &schedule, now)?;
        commit_run(tx, run_id)
    }

    pub fn refresh_swarm_deadline(&mut self, swarm_id: &str, now: &str) -> Result<()> {
        let due: Option<String> = self
            .0
            .query_row(
                "SELECT r.id FROM swarm_schedules s JOIN swarm_runs r ON r.id=s.run_id
             WHERE s.swarm_id=?1 AND r.status IN ('running','paused')
               AND s.deadline_epoch<=unixepoch(?2)",
                params![swarm_id, now],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = due {
            let tx = self.0.transaction_with_behavior(Immediate)?;
            expire(&tx, &load(&tx, &id)?, now)?;
            tx.commit()?;
        }
        Ok(())
    }

    pub fn recover_swarms(&mut self, now: &str) -> Result<Vec<SwarmRun>> {
        let tx = self.0.transaction_with_behavior(Immediate)?;
        let ids = {
            let mut stmt = tx.prepare("SELECT r.id FROM swarm_runs r JOIN swarm_schedules s ON s.run_id=r.id WHERE r.status IN ('running','paused')")?;
            stmt.query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut runs = Vec::new();
        for id in ids {
            let schedule = load(&tx, &id)?;
            if !expire(&tx, &schedule, now)? {
                // A restart must not send a claimed node again. Preserve its
                // receipt and accept a definitive outcome or explicit stop.
                reconcile(&tx, &schedule, now)?;
            }
            runs.push(run_by_id(&tx, &id)?);
        }
        tx.commit()?;
        Ok(runs)
    }

    pub fn handoff_swarm_attempt(
        &mut self,
        run_id: &str,
        claim: &SwarmHumanHandoff,
        actor: &SwarmActor,
        now: &str,
    ) -> Result<SwarmRun> {
        editor(actor)?;
        reason(&claim.summary)?;
        let tx = self.0.transaction_with_behavior(Immediate)?;
        let schedule = load(&tx, run_id)?;
        check_revision(
            &schedule,
            claim.expected_run_revision,
            claim.expected_policy_revision,
        )?;
        running(&schedule)?;
        if expire(&tx, &schedule, now)? {
            return commit_run(tx, run_id);
        }
        let attempt = ready_attempt(&tx, &schedule, &claim.attempt_id)?;
        let target = node(&schedule, &attempt.item.node_id)?;
        ensure!(
            target.topology == SwarmTopology::Local
                && target.agent_id.is_none()
                && target.provider.is_none()
                && target.host_id.is_none()
                && target.experiment_id.is_none()
                && target.reserved_cents == 0
                && matches!(
                    target.kind,
                    SwarmNodeKind::Analysis
                        | SwarmNodeKind::Coding
                        | SwarmNodeKind::Testing
                        | SwarmNodeKind::Review
                        | SwarmNodeKind::Artifact
                        | SwarmNodeKind::Evaluation
                ),
            "swarm node does not permit a human handoff"
        );
        tx.execute(
            "UPDATE swarm_attempts SET status='waiting_evidence', started_at=?1, finished_at=?1, handoff_actor_id=?2 WHERE id=?3",
            params![now,actor.id,claim.attempt_id],
        )?;
        Self::queue_workflow_review(&tx, "swarm_evidence", &schedule.graph.workspace_id, run_id)?;
        audit(
            &tx,
            &schedule,
            "handoff",
            &actor.id,
            json!({"attemptId":claim.attempt_id,"summary":claim.summary}),
            now,
        )?;
        bump(&tx, &schedule, now)?;
        commit_run(tx, run_id)
    }

    pub fn decide_swarm_approval_scoped(
        &mut self,
        approval_id: &str,
        expected_policy_revision: i64,
        approve: bool,
        actor: &SwarmActor,
        explanation: &str,
        now: &str,
    ) -> Result<SwarmRun> {
        editor(actor)?;
        reason(explanation)?;
        let tx = self.0.transaction_with_behavior(Immediate)?;
        let (attempt_id, status, scope): (String,String,String) = tx.query_row(
            "SELECT attempt_id,status,requested_scope FROM swarm_approvals WHERE id=?1 AND attempt_id IS NOT NULL",
            [approval_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
        ).context("swarm approval is not bound to a scheduler attempt")?;
        let attempt = find_attempt(&tx, &attempt_id)?;
        let run_id = attempt.item.run_id.clone();
        let schedule = load(&tx, &run_id)?;
        policy_revision(&schedule, expected_policy_revision)?;
        running(&schedule)?;
        ensure!(
            status == "pending" && attempt.item.status == "waiting_approval",
            "swarm approval is stale or already decided"
        );
        if expire(&tx, &schedule, now)? {
            return commit_run(tx, &run_id);
        }
        let target = node(&schedule, &attempt.item.node_id)?;
        let scope: Value = serde_json::from_str(&scope)?;
        ensure!(
            actor.id != schedule.starter
                && actor.id != schedule.graph.owner_id
                && scope["reassignedBy"].as_str() != Some(actor.id.as_str())
                && target.agent_id.as_deref() != Some(&actor.id),
            "cannot approve your own swarm action"
        );
        validate_target(&tx, &schedule.graph.workspace_id, &schedule.policy, target)?;
        let added = tx.execute(
            "INSERT INTO swarm_approval_votes(approval_id,actor_id,role,approve,reason,at) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT DO NOTHING",
            params![approval_id,actor.id,enum_text(&actor.role)?,approve,explanation,now],
        )?;
        ensure!(added == 1, "actor has already voted on this swarm approval");
        let votes: u16 = tx.query_row(
            "SELECT COUNT(*) FROM swarm_approval_votes WHERE approval_id=?1 AND approve=1",
            [approval_id],
            |r| r.get(0),
        )?;
        let needed =
            if target.risk_class == SwarmRiskClass::R3 && schedule.policy.require_two_person_r3 {
                2
            } else {
                1
            };
        if !approve || votes >= needed {
            tx.execute(
                "UPDATE swarm_approvals SET status=?1,actor_id=?2,reason=?3 WHERE id=?4",
                params![
                    if approve { "approved" } else { "rejected" },
                    actor.id,
                    explanation,
                    approval_id
                ],
            )?;
            // A standalone decision is the work of an approval node. Never
            // place it in the provider queue after the last vote.
            let next = if !approve {
                "failed"
            } else if target.kind != SwarmNodeKind::Approval {
                "queued"
            } else if schedule.graph.evaluator_required || !target.required_artifacts.is_empty() {
                "waiting_evidence"
            } else {
                "completed"
            };
            tx.execute(
                "UPDATE swarm_attempts SET status=?1, finished_at=?2, failure_reason=?3 WHERE id=?4",
                params![next,(next != "queued").then_some(now),(!approve).then_some("approval rejected"),attempt_id],
            )?;
            if next == "waiting_evidence" {
                Self::queue_workflow_review(
                    &tx,
                    "swarm_evidence",
                    &schedule.graph.workspace_id,
                    &run_id,
                )?;
            }
            reconcile(&tx, &schedule, now)?;
        }
        audit(
            &tx,
            &schedule,
            "approval.vote",
            &actor.id,
            json!({"approvalId":approval_id,"attemptId":attempt_id,"approved":approve,"reason":explanation,"votes":votes,"required":needed}),
            now,
        )?;
        bump(&tx, &schedule, now)?;
        commit_run(tx, &run_id)
    }

    pub fn record_swarm_artifact(
        &mut self,
        attempt_id: &str,
        expected_policy_revision: i64,
        actor: &SwarmActor,
        input: &SwarmArtifactInput,
        now: &str,
    ) -> Result<SwarmRun> {
        editor(actor)?;
        ensure!(
            swarm_identifier(&input.kind)
                && swarm_identifier(&input.title)
                && !input.content.trim().is_empty()
                && input.content.len() <= 64 * 1024
                && !input.content.contains('\0'),
            "invalid swarm artifact"
        );
        let tx = self.0.transaction_with_behavior(Immediate)?;
        let (schedule, attempt) = pending_evidence(&tx, attempt_id, expected_policy_revision)?;
        let run_id = &schedule.run.id;
        if expire(&tx, &schedule, now)? {
            return commit_run(tx, run_id);
        }
        let digest = format!(
            "sha256:{}",
            base16ct::lower::encode_string(&Sha256::digest(input.content.as_bytes()))
        );
        let artifact_id = id("swarmartifact");
        let count: u16 = tx.query_row(
            "SELECT COUNT(*) FROM swarm_artifacts WHERE attempt_id=?1",
            [attempt_id],
            |r| r.get(0),
        )?;
        ensure!(count < 32, "swarm artifact limit exceeded");
        tx.execute(
            "INSERT INTO swarm_artifacts(id,run_id,node_id,kind,title,digest,provenance,created_at,attempt_id,content) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![artifact_id,run_id,attempt.item.node_id,input.kind,input.title,digest,actor.id,now,attempt_id,input.content],
        )?;
        evidence_done(&tx, &schedule, &attempt, now)?;
        audit(
            &tx,
            &schedule,
            "artifact.record",
            &actor.id,
            json!({"attemptId":attempt_id,"artifactId":artifact_id,"digest":digest}),
            now,
        )?;
        bump(&tx, &schedule, now)?;
        commit_run(tx, run_id)
    }

    pub fn record_swarm_evaluation(
        &mut self,
        attempt_id: &str,
        expected_policy_revision: i64,
        actor: &SwarmActor,
        input: &SwarmEvaluationInput,
        now: &str,
    ) -> Result<SwarmRun> {
        editor(actor)?;
        ensure!(
            swarm_identifier(&input.rubric)
                && input.score.is_none_or(|v| v <= 100)
                && input
                    .reason
                    .as_deref()
                    .is_none_or(|why| reason(why).is_ok()),
            "invalid swarm evaluation"
        );
        let tx = self.0.transaction_with_behavior(Immediate)?;
        let (schedule, attempt) = pending_evidence(&tx, attempt_id, expected_policy_revision)?;
        ensure!(
            attempt.handoff.as_deref() != Some(&actor.id)
                && attempt.worker.as_deref() != Some(&actor.id),
            "cannot evaluate your own swarm work"
        );
        let run_id = &schedule.run.id;
        if expire(&tx, &schedule, now)? {
            return commit_run(tx, run_id);
        }
        let evaluation_id = id("swarmevaluation");
        let count: u16 = tx.query_row(
            "SELECT COUNT(*) FROM swarm_evaluations WHERE attempt_id=?1",
            [attempt_id],
            |r| r.get(0),
        )?;
        ensure!(count < 32, "swarm evaluation limit exceeded");
        tx.execute(
            "INSERT INTO swarm_evaluations(id,run_id,node_id,rubric,score,passed,blocking,reason,created_at,attempt_id) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![evaluation_id,run_id,attempt.item.node_id,input.rubric,input.score,input.passed,input.blocking,input.reason,now,attempt_id],
        )?;
        evidence_done(&tx, &schedule, &attempt, now)?;
        audit(
            &tx,
            &schedule,
            "evaluation.record",
            &actor.id,
            json!({"attemptId":attempt_id,"evaluationId":evaluation_id,"passed":input.passed,"blocking":input.blocking}),
            now,
        )?;
        bump(&tx, &schedule, now)?;
        commit_run(tx, run_id)
    }

    /// Use the same exclusions for inspection as for the transactional write.
    pub fn reviewable_swarm_attempts(
        &self,
        run: &str,
        expected_policy_revision: i64,
        actor: &SwarmActor,
    ) -> Result<std::collections::HashSet<String>> {
        let schedule = load(&self.0, run)?;
        running(&schedule)?;
        policy_revision(&schedule, expected_policy_revision)?;
        Ok(attempts(&self.0, run)?
            .into_values()
            .filter(|attempt| {
                attempt.item.status == "waiting_evidence" && can_override(attempt, actor)
            })
            .map(|attempt| attempt.item.id)
            .collect())
    }

    pub fn override_swarm_evaluation(
        &mut self,
        attempt_id: &str,
        evaluation_id: &str,
        expected_policy_revision: i64,
        actor: &SwarmActor,
        explanation: &str,
        now: &str,
    ) -> Result<SwarmRun> {
        self.override_swarm_evaluation_authorized(
            attempt_id,
            evaluation_id,
            expected_policy_revision,
            actor,
            explanation,
            now,
            || Ok(ControlFlow::<()>::Continue(())),
        )?
        .continue_value()
        .context("swarm evaluation approval pending")
    }

    #[allow(clippy::too_many_arguments)]
    pub fn override_swarm_evaluation_authorized<B>(
        &mut self,
        attempt_id: &str,
        evaluation_id: &str,
        expected_policy_revision: i64,
        actor: &SwarmActor,
        explanation: &str,
        now: &str,
        admit: impl FnOnce() -> Result<ControlFlow<B>>,
    ) -> Result<ControlFlow<B, SwarmRun>> {
        ensure!(
            actor.role == CollaborationRole::Admin && swarm_identifier(&actor.id),
            "swarm evaluation override requires admin role"
        );
        reason(explanation)?;
        let tx = self.0.transaction_with_behavior(Immediate)?;
        let (schedule, attempt) = pending_evidence(&tx, attempt_id, expected_policy_revision)?;
        ensure!(
            can_override(&attempt, actor),
            "cannot override your own swarm work"
        );
        let run_id = &schedule.run.id;
        let overridden: Option<bool> = tx
            .query_row(
                &format!(
                    "{EVALUATION_OVERRIDES}
             SELECT o.evaluation_id IS NOT NULL
             FROM swarm_evaluations e
             LEFT JOIN overrides o ON o.attempt_id=e.attempt_id AND o.evaluation_id=e.id
             WHERE e.run_id=?1 AND e.attempt_id=?2 AND e.id=?3 AND e.blocking=1 AND e.passed=0",
                ),
                params![run_id, attempt_id, evaluation_id],
                |row| row.get(0),
            )
            .optional()?;
        ensure!(
            overridden.is_some(),
            "select the exact failed blocking evaluation for this attempt"
        );
        ensure!(
            overridden == Some(false),
            "swarm evaluation is already overridden"
        );
        if expire(&tx, &schedule, now)? {
            return commit_run(tx, run_id).map(ControlFlow::Continue);
        }
        if let ControlFlow::Break(deferred) = admit()? {
            return Ok(ControlFlow::Break(deferred));
        }
        audit(
            &tx,
            &schedule,
            "evaluation.override",
            &actor.id,
            json!({"attemptId":attempt_id,"evaluationId":evaluation_id,"policyRevision":expected_policy_revision,"reason":explanation}),
            now,
        )?;
        evidence_done(&tx, &schedule, &attempt, now)?;
        bump(&tx, &schedule, now)?;
        commit_run(tx, run_id).map(ControlFlow::Continue)
    }

    pub fn start_swarm(
        &mut self,
        swarm_id: &str,
        actor: &SwarmActor,
        request_id: &str,
        expected_policy_revision: i64,
        now: &str,
    ) -> Result<SwarmRun> {
        self.start_swarm_bound(
            swarm_id,
            actor,
            request_id,
            expected_policy_revision,
            now,
            None,
        )
    }

    pub fn swarm_definition_digest(graph: &SwarmDefinition) -> Result<String> {
        Ok(base16ct::lower::encode_string(&Sha256::digest(
            serde_json::to_vec(graph)?,
        )))
    }

    pub fn start_swarm_bound(
        &mut self,
        swarm_id: &str,
        actor: &SwarmActor,
        request_id: &str,
        expected_policy_revision: i64,
        now: &str,
        expected_definition_digest: Option<&str>,
    ) -> Result<SwarmRun> {
        self.start_swarm_scoped(
            swarm_id,
            actor,
            request_id,
            expected_policy_revision,
            now,
            expected_definition_digest.map_or(StartBinding::Local, StartBinding::Paired),
        )
    }

    pub fn scheduled_swarm_digest(&self, swarm_id: &str) -> Result<String> {
        let graph = self.swarm_definition(swarm_id)?;
        scheduled_template(&graph, &self.server_id()?)?;
        let policy = self.swarm_policy(swarm_id)?;
        validate_targets(&self.0, &graph, &policy)?;
        Self::swarm_definition_digest(&graph)
    }

    /// Recovery never creates a new run, including after a lost final receipt.
    pub fn scheduled_swarm_receipt(
        &self,
        swarm_id: &str,
        invocation: &str,
        policy_revision: i64,
        digest: &str,
    ) -> Result<Option<String>> {
        let row: Option<(String, i64, String)> = self
            .0
            .query_row(
                "SELECT run_id,policy_revision,definition_json FROM swarm_schedules
             WHERE swarm_id=?1 AND actor_id='local-owner' AND request_id=?2",
                params![swarm_id, format!("schedule:{invocation}")],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((run, revision, frozen)) = row else {
            return Ok(None);
        };
        ensure!(
            revision == policy_revision
                && Self::swarm_definition_digest(&serde_json::from_str(&frozen)?)? == digest,
            "saved Swarm receipt belongs to another scope"
        );
        Ok(Some(run))
    }

    pub fn start_scheduled_swarm(
        &mut self,
        swarm_id: &str,
        invocation: &str,
        policy_revision: i64,
        digest: &str,
        now: &str,
    ) -> Result<SwarmRun> {
        ensure!(
            invocation.starts_with("automation-") && swarm_identifier(invocation),
            "invalid scheduled Swarm invocation"
        );
        self.start_swarm_scoped(
            swarm_id,
            &SwarmActor {
                id: "local-owner".into(),
                role: CollaborationRole::Admin,
            },
            &format!("schedule:{invocation}"),
            policy_revision,
            now,
            StartBinding::Schedule(digest),
        )
    }

    fn start_swarm_scoped(
        &mut self,
        swarm_id: &str,
        actor: &SwarmActor,
        request_id: &str,
        expected_policy_revision: i64,
        now: &str,
        binding: StartBinding<'_>,
    ) -> Result<SwarmRun> {
        editor(actor)?;
        let scheduled = matches!(binding, StartBinding::Schedule(_));
        ensure!(
            scheduled == request_id.starts_with("schedule:"),
            "reserved Swarm schedule key"
        );
        let (expected_definition_digest, agent_request) = match binding {
            StartBinding::Local => (None, None),
            StartBinding::Paired(digest) | StartBinding::Schedule(digest) => (Some(digest), None),
            StartBinding::Agent(request) => (
                Some(request.expected_definition_digest.as_str()),
                Some(request),
            ),
        };
        ensure!(
            swarm_identifier(request_id),
            "invalid swarm start request ID"
        );
        let tx = Transaction::new_unchecked(&self.0, Immediate)?;
        if let Some(request) = agent_request
            && let Some(saved) = paired_agent::request_by_key(&tx, swarm_id, &actor.id, request_id)?
        {
            ensure!(
                saved.request == *request,
                "paired agent request conflicts with its stored binding"
            );
            let run = saved
                .run_id
                .context("paired agent request was canceled before starting")?;
            return run_by_id(&tx, &run);
        }
        let replay = tx.query_row(
            "SELECT run_id,policy_revision,definition_json FROM swarm_schedules WHERE swarm_id=?1 AND actor_id=?2 AND request_id=?3",
            params![swarm_id, actor.id, request_id], |r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?)),
        ).optional()?;
        if let Some((run_id, revision, frozen)) = replay {
            ensure!(
                agent_request.is_none() && paired_agent::request_by_run(&tx, &run_id)?.is_none(),
                "swarm start request belongs to another placement"
            );
            ensure!(
                revision == expected_policy_revision,
                "swarm start request conflicts with its stored policy revision"
            );
            if let Some(expected) = expected_definition_digest {
                ensure!(
                    Self::swarm_definition_digest(&serde_json::from_str(&frozen)?)? == expected,
                    "swarm start request conflicts with its frozen definition"
                );
            }
            return run_by_id(&tx, &run_id);
        }
        ensure_no_live_run(&tx, swarm_id)?;
        let graph = self.swarm_definition(swarm_id)?;
        graph.validate()?;
        if scheduled {
            scheduled_template(&graph, &self.server_id()?)?;
        }
        ensure!(
            !graph.nodes.is_empty(),
            "swarm must contain at least one node"
        );
        if let Some(request) = agent_request {
            paired_agent::require_current_membership(&tx, request, now)?;
        }
        let (policy, revision) = read_policy(&tx, swarm_id)?;
        ensure!(
            revision == expected_policy_revision,
            "swarm policy revision is stale"
        );
        policy.validate()?;
        if let Some(expected) = expected_definition_digest {
            ensure!(
                if scheduled {
                    actor.role == CollaborationRole::Admin && actor.id == "local-owner"
                } else if agent_request.is_some() {
                    policy.allow_paired_agent_requests
                } else {
                    policy.allow_paired_run_creation
                },
                "paired run creation has not been enabled"
            );
            ensure!(
                Self::swarm_definition_digest(&graph)? == expected,
                "swarm definition changed; refresh before starting"
            );
        }
        if graph.is_change_review() {
            ensure!(
                expected_definition_digest.is_none() && actor.id == graph.owner_id,
                "a review must be started directly by its owner"
            );
            validate_review_policy(&graph, &policy)?;
        }
        validate_targets(&tx, &graph, &policy)?;
        for offer in graph
            .nodes
            .iter()
            .filter_map(|node| node.hub_measurement.as_ref())
        {
            ensure!(tx.query_row(
                "SELECT COALESCE(unixepoch(?1,'subsec') * 1000 < ?2,0) AND NOT EXISTS (
                   SELECT 1 FROM swarm_audit WHERE action='hub.measurement.bind'
                     AND json_extract(detail_json,'$.workerId')=?3 AND json_extract(detail_json,'$.hubRunId')=?4)",
                params![now, offer.expires_ms, offer.worker_id.to_string(), offer.run_id.to_string()],
                |row| row.get::<_, bool>(0),
            )?, "This Hub transfer expired or was already used. Review a new transfer.");
        }
        let run_id = id("swarmrun");
        let timestamp = epoch(&tx, now)?;
        let local_deadline = timestamp + graph.budget.wall_clock_seconds as i64;
        let deadline = if let Some(request) = agent_request {
            let target = graph.paired_agent_offer_node()?;
            ensure!(
                graph.workspace_id == request.workspace_id
                    && target.reserved_cents == request.reserved_cents,
                "paired agent workspace or reservation changed"
            );
            local_deadline.min(request.deadline_epoch)
        } else {
            local_deadline
        };
        ensure!(deadline > timestamp, "paired agent deadline expired");
        tx.execute(
            "INSERT INTO swarm_runs(id,swarm_id,status,revision,started_at,created_at) VALUES(?1,?2,'running',1,?3,?3)",
            params![run_id,swarm_id,now],
        )?;
        tx.execute(
            "INSERT INTO swarm_schedules(run_id,swarm_id,actor_id,request_id,policy_revision,definition_json,policy_json,deadline_epoch)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![run_id,swarm_id,actor.id,request_id,revision,serde_json::to_string(&graph)?,serde_json::to_string(&policy)?,deadline],
        )?;
        if let Some(request) = agent_request {
            paired_agent::insert_request(&tx, request, Some(&run_id))?;
        }
        let schedule = load(&tx, &run_id)?;
        reconcile(&tx, &schedule, now)?;
        let mut detail = json!({"policyRevision": revision, "requestId": request_id});
        if scheduled {
            detail["trigger"] = json!("schedule");
            detail["definitionDigest"] = json!(expected_definition_digest);
        }
        audit(&tx, &schedule, "start", &actor.id, detail, now)?;
        commit_run(tx, &run_id)
    }

    pub fn swarm_policy_revision(&self, swarm_id: &str) -> Result<i64> {
        Ok(read_policy(&self.0, swarm_id)?.1)
    }

    pub fn swarm_run(&self, run_id: &str) -> Result<SwarmRun> {
        run_by_id(&self.0, run_id)
    }

    pub fn swarm_run_policy_revision(&self, run_id: &str) -> Result<i64> {
        Ok(self.0.query_row(
            "SELECT policy_revision FROM swarm_schedules WHERE run_id=?1",
            [run_id],
            |r| r.get(0),
        )?)
    }

    pub fn update_swarm_policy(
        &mut self,
        swarm_id: &str,
        policy: &SwarmPolicy,
        expected_policy_revision: i64,
        actor: &SwarmActor,
        now: &str,
    ) -> Result<i64> {
        self.update_swarm_policy_authorized(
            swarm_id,
            policy,
            expected_policy_revision,
            actor,
            now,
            || Ok(ControlFlow::<()>::Continue(())),
        )?
        .continue_value()
        .context("swarm policy approval pending")
    }

    pub fn update_swarm_policy_authorized<B>(
        &mut self,
        swarm_id: &str,
        policy: &SwarmPolicy,
        expected_policy_revision: i64,
        actor: &SwarmActor,
        now: &str,
        admit: impl FnOnce() -> Result<ControlFlow<B>>,
    ) -> Result<ControlFlow<B, i64>> {
        editor(actor)?;
        policy.validate()?;
        let tx = Transaction::new_unchecked(&self.0, Immediate)?;
        ensure_no_live_run(&tx, swarm_id)?;
        let (old_policy, revision) = read_policy(&tx, swarm_id)?;
        ensure!(
            expected_policy_revision == revision,
            "swarm policy revision is stale"
        );
        ensure!(
            policy.allow_parent_review == old_policy.allow_parent_review
                || actor.role.can_manage_members(),
            "only workspace admins can change swarm parent review"
        );
        ensure!(
            policy.allow_paired_run_creation == old_policy.allow_paired_run_creation
                || actor.role.can_manage_members(),
            "only workspace admins can change paired swarm run creation"
        );
        ensure!(
            policy.allow_paired_draft_creation == old_policy.allow_paired_draft_creation
                || actor.role.can_manage_members(),
            "only workspace admins can change paired swarm draft creation"
        );
        if policy.allow_paired_agent_requests != old_policy.allow_paired_agent_requests {
            ensure!(
                actor.id == "local-owner" && actor.role.can_manage_members(),
                "only the local owner can change paired agent requests"
            );
            if policy.allow_paired_agent_requests {
                let graph = self.swarm_definition(swarm_id)?;
                validate_target(
                    &tx,
                    &graph.workspace_id,
                    policy,
                    graph.paired_agent_offer_node()?,
                )?;
            }
        }
        if let ControlFlow::Break(deferred) = admit()? {
            return Ok(ControlFlow::Break(deferred));
        }
        let revision: i64 = tx.query_row(
            "UPDATE swarm_policies SET policy_json=?1,revision=revision+1 WHERE swarm_id=?2 RETURNING revision",
            params![serde_json::to_string(policy)?,swarm_id], |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO swarm_audit(id,swarm_id,action,actor_id,detail_json,at) VALUES(?1,?2,'policy.update',?3,?4,?5)",
            params![id("swarmaudit"),swarm_id,actor.id,json!({"policyRevision": revision}).to_string(),now],
        )?;
        tx.commit()?;
        Ok(ControlFlow::Continue(revision))
    }

    pub fn control_swarm(
        &mut self,
        run_id: &str,
        command: SwarmControl,
        expected_run_revision: i64,
        actor: &SwarmActor,
        now: &str,
    ) -> Result<SwarmRun> {
        editor(actor)?;
        let tx = self.0.transaction_with_behavior(Immediate)?;
        let mut schedule = load(&tx, run_id)?;
        ensure!(
            schedule.run.revision == expected_run_revision,
            "swarm run revision is stale"
        );
        ensure!(!schedule.run.status.is_terminal(), "swarm run is terminal");
        if expire(&tx, &schedule, now)? {
            return commit_run(tx, run_id);
        }
        let (action, detail) = match command {
            SwarmControl::Pause => {
                ensure!(
                    schedule.run.status == SwarmRunStatus::Running,
                    "only a running swarm can be paused"
                );
                tx.execute(
                    "UPDATE swarm_runs SET status='paused' WHERE id=?1",
                    [run_id],
                )?;
                ("pause", json!({}))
            }
            SwarmControl::Resume => {
                ensure!(
                    schedule.run.status == SwarmRunStatus::Paused,
                    "only a paused swarm can resume"
                );
                tx.execute(
                    "UPDATE swarm_runs SET status='running' WHERE id=?1",
                    [run_id],
                )?;
                schedule.run.status = SwarmRunStatus::Running;
                reconcile(&tx, &schedule, now)?;
                ("resume", json!({}))
            }
            SwarmControl::Cancel => {
                terminate(&tx, &schedule, "canceled", now, "swarm canceled")?;
                ("cancel", json!({}))
            }
            SwarmControl::Retry { node_id } => {
                running(&schedule)?;
                ensure!(
                    !schedule.graph.is_change_review(),
                    "prepare a new review instead of retrying"
                );
                let node = node(&schedule, &node_id)?;
                let previous = attempts(&tx, run_id)?
                    .remove(&node_id)
                    .context("swarm node has not run")?;
                ensure!(previous.can_retry(node), "swarm node cannot retry");
                enqueue(&tx, &schedule, node, previous.item.attempt + 1, now)?;
                ("retry", json!({"nodeId": node_id}))
            }
        };
        bump(&tx, &schedule, now)?;
        audit(&tx, &schedule, action, &actor.id, detail, now)?;
        commit_run(tx, run_id)
    }

    pub fn claim_swarm_attempt(
        &mut self,
        run_id: &str,
        claim: &SwarmClaim,
        now: &str,
    ) -> Result<Option<SwarmDispatch>> {
        self.claim_swarm_attempt_with_device(run_id, claim, now, None)
    }

    pub fn claim_swarm_attempt_with_device(
        &mut self,
        run_id: &str,
        claim: &SwarmClaim,
        now: &str,
        device_grant: Option<&SwarmDeviceGrant>,
    ) -> Result<Option<SwarmDispatch>> {
        ensure!(
            swarm_identifier(&claim.worker_id),
            "invalid swarm worker identity"
        );
        let tx = self.0.transaction_with_behavior(Immediate)?;
        let schedule = load(&tx, run_id)?;
        check_revision(
            &schedule,
            claim.expected_run_revision,
            claim.expected_policy_revision,
        )?;
        if expire(&tx, &schedule, now)? {
            tx.commit()?;
            return Ok(None);
        }
        running(&schedule)?;
        let attempt = ready_attempt(&tx, &schedule, &claim.attempt_id)?;
        validate_review_policy(&schedule.graph, &schedule.policy)?;
        ensure!(
            !schedule.graph.is_change_review() || device_grant.is_none(),
            "a review must be dispatched directly by its owner"
        );
        let target = node(&schedule, &attempt.item.node_id)?;
        ensure!(
            claim.reserved_cents == target.reserved_cents,
            "swarm cost reservation differs from frozen node"
        );
        if target.is_paired_placement() || target.hub_measurement.is_some() {
            ensure!(
                device_grant.is_none(),
                "paired or Hub placement must be dispatched by the source host"
            );
        }
        if target.hub_measurement.is_some() {
            ensure!(
                claim.worker_id.starts_with("swarmworker_"),
                "Hub measurement requires a host worker"
            );
        }
        let limit = schedule.graph.budget.max_parallel.min(SWARM_MAX_PARALLEL);
        if schedule.run.active_children >= limit {
            return Ok(None);
        }
        let reserved: u64 = tx.query_row(
            "SELECT COALESCE(SUM(reserved_cents),0) FROM swarm_attempts WHERE run_id=?1 AND status='running'",
            [run_id], |r| Ok(u64::from(r.get::<_,u32>(0)?)),
        )?;
        ensure!(
            schedule.run.spent_cents + reserved + claim.reserved_cents
                <= schedule.graph.budget.provider_budget_cents,
            "swarm provider budget is exhausted"
        );
        validate_target(&tx, &schedule.graph.workspace_id, &schedule.policy, target)?;
        tx.execute(
            "UPDATE swarm_attempts SET status='running',started_at=?1,worker_id=?2,reserved_cents=?3 WHERE id=?4",
            params![now,claim.worker_id,claim.reserved_cents as i64,claim.attempt_id],
        )?;
        if target.is_paired_placement() {
            tx.execute(
                "INSERT INTO swarm_measurement_links(attempt_id,worker_id,placement) VALUES(?1,?2,?3)",
                params![claim.attempt_id, claim.worker_id, if target.paired_agent.is_some() { "agent" } else { "measurement" }],
            )?;
        }
        bump(&tx, &schedule, now)?;
        let mut detail =
            json!({"attemptId": claim.attempt_id, "reservedCents": claim.reserved_cents});
        if let Some(grant) = device_grant {
            detail["deviceGrant"] = serde_json::to_value(grant)?;
        }
        audit(&tx, &schedule, "claim", &claim.worker_id, detail, now)?;
        let dispatch = dispatch(&tx, &schedule, find_attempt(&tx, &claim.attempt_id)?)?;
        tx.commit()?;
        Ok(Some(dispatch))
    }

    pub fn validate_swarm_dispatch(
        &self,
        attempt_id: &str,
        expected_policy_revision: i64,
        worker_id: &str,
        now: &str,
    ) -> Result<SwarmDispatch> {
        let attempt = find_attempt(&self.0, attempt_id)?;
        let schedule = load(&self.0, &attempt.item.run_id)?;
        running(&schedule)?;
        validate_review_policy(&schedule.graph, &schedule.policy)?;
        policy_revision(&schedule, expected_policy_revision)?;
        ensure!(
            epoch(&self.0, now)? < schedule.deadline,
            "swarm wall-clock budget expired"
        );
        check_worker(&attempt, worker_id)?;
        validate_target(
            &self.0,
            &schedule.graph.workspace_id,
            &schedule.policy,
            node(&schedule, &attempt.item.node_id)?,
        )?;
        dispatch(&self.0, &schedule, attempt)
    }

    pub fn read_swarm_dispatch_claim(
        &self,
        attempt_id: &str,
        expected_policy_revision: i64,
        worker_id: &str,
    ) -> Result<SwarmDispatch> {
        let attempt = find_attempt(&self.0, attempt_id)?;
        let schedule = load(&self.0, &attempt.item.run_id)?;
        policy_revision(&schedule, expected_policy_revision)?;
        ensure!(
            attempt.worker.as_deref() == Some(worker_id),
            "swarm claim belongs to another worker"
        );
        dispatch(&self.0, &schedule, attempt)
    }

    pub fn finish_swarm_attempt(
        &mut self,
        attempt_id: &str,
        expected_policy_revision: i64,
        worker_id: &str,
        result: &SwarmAttemptResult,
        now: &str,
    ) -> Result<SwarmRun> {
        self.finish_swarm_attempt_scoped(
            attempt_id,
            expected_policy_revision,
            worker_id,
            result,
            now,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_swarm_attempt_scoped(
        &mut self,
        attempt_id: &str,
        expected_policy_revision: i64,
        worker_id: &str,
        result: &SwarmAttemptResult,
        now: &str,
        placement: Option<PairedSettlement<'_>>,
    ) -> Result<SwarmRun> {
        ensure!(
            result
                .failure_reason
                .as_ref()
                .is_none_or(|s| !s.trim().is_empty() && s.len() <= 4096)
                && result
                    .summary
                    .as_ref()
                    .is_none_or(|s| !s.trim().is_empty() && s.len() <= 16 * 1024)
                && result.metrics.len() <= 64
                && result.metrics.keys().all(|key| swarm_identifier(key)),
            "invalid swarm worker result"
        );
        // Read the linked measurement on the same connection and transaction as
        // the scheduler update, so an unconfirmed receipt cannot race completion.
        let tx = Transaction::new_unchecked(&self.0, Immediate)?;
        let attempt = find_attempt(&tx, attempt_id)?;
        let run_id = attempt.item.run_id.clone();
        let schedule = load(&tx, &run_id)?;
        policy_revision(&schedule, expected_policy_revision)?;
        check_worker(&attempt, worker_id)?;
        ensure!(
            matches!(
                schedule.run.status,
                SwarmRunStatus::Running | SwarmRunStatus::Paused
            ),
            "swarm run is terminal"
        );
        let not_sent = matches!(
            placement,
            Some(PairedSettlement::Agent(_, PairedAgentOutcome::NotSent))
        );
        if !not_sent && expire(&tx, &schedule, now)? {
            return commit_run(tx, &run_id);
        }
        let overdraft = result.spent_cents > attempt.reserved;
        let target = node(&schedule, &attempt.item.node_id)?;
        let hub_receipt = match placement {
            Some(PairedSettlement::HubMeasurement(id)) => Some(id),
            _ => None,
        };
        if target.is_paired_hub_measurement() && result.success {
            validate_target(&tx, &schedule.graph.workspace_id, &schedule.policy, target)?;
            let expected = recovery::hub_experiment_id(&tx, &attempt)?
                .context("paired Hub measurement has no reserved Research receipt")?;
            ensure!(
                hub_receipt == Some(expected.as_str()),
                "paired Hub measurement requires the exact kept destination receipt"
            );
        } else {
            ensure!(hub_receipt.is_none(), "not a kept paired Hub measurement");
        }
        if target.hub_measurement.is_some() && !target.is_paired_hub_measurement() && result.success
        {
            let id = recovery::hub_experiment_id(&tx, &attempt)?
                .context("Hub measurement has no bound Research receipt")?;
            let task = dispatch(&tx, &schedule, attempt.clone())?;
            ensure!(
                self.linked_experiment_result(&task, &id)?.as_ref() == Some(result),
                "Hub measurement requires the exact kept Research result"
            );
        }
        ensure!(
            target.paired_agent.is_some() == matches!(placement, Some(PairedSettlement::Agent(..))),
            "paired agent requires an exact destination receipt"
        );
        if let Some(PairedSettlement::Agent(remote, outcome)) = placement {
            ensure!(!overdraft, "paired agent exceeded its reserved budget");
            let stage = match outcome {
                PairedAgentOutcome::Completed { .. } => "completed",
                PairedAgentOutcome::Failed { .. } | PairedAgentOutcome::NotSent => "failed",
                PairedAgentOutcome::Unconfirmed => "unconfirmed",
            };
            ensure!(tx.execute(
                "UPDATE swarm_measurement_links SET remote_run_id=COALESCE(remote_run_id,?3),stage=?4
                 WHERE attempt_id=?1 AND worker_id=?2 AND placement='agent'
                   AND (?3 IS NULL OR remote_run_id IS NULL OR remote_run_id=?3)
                   AND stage IN ('starting','running','review','unconfirmed')
                   AND (NOT ?5 OR (stage='starting' AND remote_run_id IS NULL))",
                params![attempt_id,worker_id,remote,stage,not_sent],
            )? == 1, "paired agent identity or status changed");
        }
        let (status, failure, retryable) = if overdraft {
            ("failed", Some("worker exceeded its reserved budget"), false)
        } else if result.success {
            (
                if schedule.graph.evaluator_required || !target.required_artifacts.is_empty() {
                    "waiting_evidence"
                } else {
                    "completed"
                },
                None,
                false,
            )
        } else {
            (
                "failed",
                Some(
                    result
                        .failure_reason
                        .as_deref()
                        .unwrap_or("worker reported failure"),
                ),
                target.hub_measurement.is_none(),
            )
        };
        tx.execute("UPDATE swarm_attempts SET status=?1,failure_reason=?2,finished_at=?3,retryable=?4 WHERE id=?5",
            params![status,failure,now,retryable,attempt_id])?;
        if status == "waiting_evidence" {
            Self::queue_workflow_review(
                &tx,
                "swarm_evidence",
                &schedule.graph.workspace_id,
                &run_id,
            )?;
        }
        if target.paired_measurement.is_some() {
            let bytes = if result.success {
                Some(
                    *result
                        .metrics
                        .get("bytes")
                        .filter(|v| **v >= 0)
                        .context("paired measurement requires verified bytes")?,
                )
            } else {
                None
            };
            ensure!(
                tx.execute(
                    "UPDATE swarm_measurement_links SET stage=?1,kept_bytes=?2
                 WHERE attempt_id=?3 AND worker_id=?4 AND placement='measurement' AND (?2 IS NULL OR remote_run_id IS NOT NULL)
                   AND (?5 IS NULL OR remote_run_id=?5)
                   AND stage IN ('starting','running','review','unconfirmed')",
                    params![
                        if bytes.is_some() { "kept" } else { "failed" },
                        bytes,
                        attempt_id,
                        worker_id,
                        hub_receipt
                    ],
                )? == 1,
                "paired measurement receipt is missing or closed"
            );
        }
        let charged = result.spent_cents.min(10_000_001);
        tx.execute(
            "UPDATE swarm_runs SET spent_cents=spent_cents+?1 WHERE id=?2",
            params![charged as i64, run_id],
        )?;
        audit(
            &tx,
            &schedule,
            "worker.result",
            worker_id,
            json!({"attemptId": attempt_id, "result": result, "status": status}),
            now,
        )?;
        // A proven unsent attempt already released its hold. Expiry still
        // closes the run and charges any other unresolved active claims.
        if not_sent && expire(&tx, &schedule, now)? {
            return commit_run(tx, &run_id);
        }
        if overdraft {
            terminate(
                &tx,
                &schedule,
                "failed",
                now,
                "worker exceeded its reserved budget",
            )?;
        } else {
            reconcile(&tx, &schedule, now)?;
        }
        bump(&tx, &schedule, now)?;
        commit_run(tx, &run_id)
    }
}

#[derive(Clone, Copy)]
enum PairedSettlement<'a> {
    Agent(Option<&'a str>, PairedAgentOutcome),
    HubMeasurement(&'a str),
}

pub(super) fn ensure_no_live_run(db: &Connection, swarm_id: &str) -> Result<()> {
    let active: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_runs WHERE swarm_id=?1 AND status IN ('queued','running','paused'))",
        [swarm_id], |r|r.get(0),
    )?;
    ensure!(!active, "swarm already has an active run");
    Ok(())
}

fn editor(actor: &SwarmActor) -> Result<()> {
    ensure!(
        actor.role.can_edit() && swarm_identifier(&actor.id),
        "swarm operation requires an authenticated editor"
    );
    Ok(())
}

fn reason(value: &str) -> Result<()> {
    ensure!(
        !value.trim().is_empty() && value.len() <= 4096 && !value.contains('\0'),
        "swarm operation requires a bounded reason"
    );
    Ok(())
}

fn epoch(db: &Connection, now: &str) -> Result<i64> {
    let epoch: Option<i64> = db.query_row("SELECT unixepoch(?1)", [now], |r| r.get(0))?;
    epoch.context("invalid swarm timestamp")
}

fn enum_text(value: &impl serde::Serialize) -> Result<String> {
    let value = serde_json::to_value(value)?;
    Ok(value
        .as_str()
        .context("invalid swarm enumeration")?
        .to_owned())
}

fn read_policy(db: &Connection, swarm_id: &str) -> Result<(SwarmPolicy, i64)> {
    let (policy, revision): (String, i64) = db.query_row(
        "SELECT policy_json,revision FROM swarm_policies WHERE swarm_id=?1",
        [swarm_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((serde_json::from_str(&policy)?, revision))
}

fn run_by_id(db: &Connection, run_id: &str) -> Result<SwarmRun> {
    Ok(db.query_row(
        "SELECT id,swarm_id,status,revision,started_at,finished_at,spent_seconds,spent_cents,active_children,created_at FROM swarm_runs WHERE id=?1",
        [run_id], |r| {
            let status: String = r.get(2)?;
            Ok(SwarmRun{
                id:r.get(0)?,swarm_id:r.get(1)?,status:serde_json::from_value(Value::String(status)).map_err(|_|rusqlite::Error::InvalidQuery)?,
                revision:r.get(3)?,started_at:r.get(4)?,finished_at:r.get(5)?,spent_seconds:r.get::<_,u32>(6)?.into(),
                spent_cents:r.get::<_,u32>(7)?.into(),active_children:r.get(8)?,created_at:r.get(9)?,
            })
        },
    )?)
}

fn commit_run(tx: Transaction<'_>, run_id: &str) -> Result<SwarmRun> {
    let run = run_by_id(&tx, run_id)?;
    tx.commit()?;
    Ok(run)
}

fn load(db: &Connection, run_id: &str) -> Result<Schedule> {
    let (graph, policy, policy_revision, starter, deadline): (String,String,i64,String,i64) = db.query_row(
        "SELECT definition_json,policy_json,policy_revision,actor_id,deadline_epoch FROM swarm_schedules WHERE run_id=?1",
        [run_id], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
    ).context("swarm run has no scheduler state")?;
    Ok(Schedule {
        run: run_by_id(db, run_id)?,
        graph: serde_json::from_str(&graph)?,
        policy: serde_json::from_str(&policy)?,
        policy_revision,
        starter,
        deadline,
    })
}

fn scheduled_template(graph: &SwarmDefinition, host: &str) -> Result<()> {
    ensure!(
        !graph.is_change_review()
            && graph.owner_id == "local-owner"
            && !graph.nodes.is_empty()
            && graph
                .nodes
                .iter()
                .all(|node| node.topology == SwarmTopology::Local
                    && node.host_id.as_deref().is_none_or(|target| target == host)
                    && !node.is_paired_placement()
                    && node.hub_measurement.is_none()),
        "scheduling requires a saved local owner workflow without transfers"
    );
    Ok(())
}

fn validate_review_policy(graph: &SwarmDefinition, policy: &SwarmPolicy) -> Result<()> {
    graph.validate_review()?;
    ensure!(
        !graph.is_change_review()
            || (!policy.network_allowed && policy.external_destinations.is_empty()),
        "read-only reviews require network access and external destinations off"
    );
    Ok(())
}

fn validate_targets(db: &Connection, graph: &SwarmDefinition, policy: &SwarmPolicy) -> Result<()> {
    for target in &graph.nodes {
        validate_target(db, &graph.workspace_id, policy, target)?;
    }
    Ok(())
}

fn validate_target(
    db: &Connection,
    workspace_id: &str,
    policy: &SwarmPolicy,
    node: &SwarmNode,
) -> Result<()> {
    let archived: bool = db.query_row(
        "SELECT archived FROM workspaces WHERE id=?1",
        [workspace_id],
        |r| r.get(0),
    )?;
    ensure!(!archived, "swarm workspace is archived");
    policy.admit_node(node)?;
    if node.is_paired_hub_measurement() {
        let source: String = db.query_row("SELECT id FROM host", [], |row| row.get(0))?;
        ensure!(
            node.host_id.as_deref() != Some(source.as_str())
                && policy.host_allowlist.contains(&source),
            "allow both distinct workflow hosts before dispatching paired Hub work"
        );
    }
    if node.is_paired_placement() {
        // The destination owns this definition and its workspace.
        return Ok(());
    }
    if let Some(agent_id) = &node.agent_id {
        let provider: Option<String> = db
            .query_row(
                "SELECT provider FROM agents WHERE id=?1 AND workspace_id=?2 AND archived=0",
                params![agent_id, workspace_id],
                |r| r.get(0),
            )
            .optional()?;
        let provider = provider
            .context("swarm agent is missing, archived, or belongs to another workspace")?;
        ensure!(
            node.provider
                .as_ref()
                .is_some_and(|expected| expected == &provider),
            "swarm agent provider must match the frozen node provider"
        );
    }
    if let Some(offer) = &node.hub_measurement {
        ensure!(
            offer.workspace_id == workspace_id
                && recovery::hub_target_matches(db, node, workspace_id)?,
            "Hub measurement requires the pinned local built-in Research experiment with no provider budget"
        );
        return Ok(());
    }
    if let Some(experiment_id) = &node.experiment_id {
        let command: String = db.query_row(
            "SELECT json_extract(evaluator_json,'$.command') FROM experiments WHERE id=?1 AND workspace_id=?2",
            params![experiment_id, workspace_id],
            |r| r.get(0),
        ).optional()?.context("swarm experiment belongs to a different workspace or does not exist")?;
        ensure!(
            !command.starts_with(pilsner_domain::experiment::BUN_EVALUATOR_PREFIX),
            "confirm and run the Bun evaluator directly in Research"
        );
        ensure!(
            node.kind == SwarmNodeKind::Experiment,
            "experiment target must be an experiment node"
        );
    }
    Ok(())
}

fn node<'a>(schedule: &'a Schedule, node_id: &str) -> Result<&'a SwarmNode> {
    schedule
        .graph
        .nodes
        .iter()
        .find(|node| node.id == node_id)
        .context("swarm node not in frozen graph")
}

fn attempt_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Attempt> {
    Ok(Attempt {
        item: SwarmAttempt {
            id: r.get(0)?,
            run_id: r.get(1)?,
            node_id: r.get(2)?,
            attempt: r.get(3)?,
            status: r.get(4)?,
            failure_reason: r.get(5)?,
            started_at: r.get(6)?,
            finished_at: r.get(7)?,
        },
        worker: r.get(8)?,
        reserved: r.get::<_, u32>(9)?.into(),
        retryable: r.get(10)?,
        handoff: r.get(11)?,
    })
}

const ATTEMPT_COLUMNS: &str = "id,run_id,node_id,attempt,status,failure_reason,started_at,finished_at,worker_id,reserved_cents,retryable,handoff_actor_id";

fn find_attempt(db: &Connection, attempt_id: &str) -> Result<Attempt> {
    Ok(db.query_row(
        &format!("SELECT {ATTEMPT_COLUMNS} FROM swarm_attempts WHERE id=?1"),
        [attempt_id],
        attempt_row,
    )?)
}

fn attempts(db: &Connection, run_id: &str) -> Result<HashMap<String, Attempt>> {
    let mut stmt = db.prepare(&format!(
        "SELECT {ATTEMPT_COLUMNS} FROM swarm_attempts WHERE run_id=?1 ORDER BY attempt"
    ))?;
    let mut map = HashMap::new();
    for item in stmt.query_map([run_id], attempt_row)? {
        let item = item?;
        map.insert(item.item.node_id.clone(), item);
    }
    Ok(map)
}

fn dependencies_done(target: &SwarmNode, attempts: &HashMap<String, Attempt>) -> bool {
    target.depends_on.iter().all(|id| {
        attempts
            .get(id)
            .is_some_and(|item| item.item.status == "completed")
    })
}

fn ready_attempt(db: &Connection, schedule: &Schedule, attempt_id: &str) -> Result<Attempt> {
    let attempt = find_attempt(db, attempt_id)?;
    ensure!(
        attempt.item.run_id == schedule.run.id && attempt.item.status == "queued",
        "swarm attempt is stale or is not ready"
    );
    let latest = attempts(db, &schedule.run.id)?;
    ensure!(
        latest
            .get(&attempt.item.node_id)
            .is_some_and(|item| item.item.id == attempt_id)
            && dependencies_done(node(schedule, &attempt.item.node_id)?, &latest),
        "swarm attempt is stale or its dependencies are not complete"
    );
    Ok(attempt)
}

fn check_worker(attempt: &Attempt, worker_id: &str) -> Result<()> {
    ensure!(
        attempt.item.status == "running" && attempt.worker.as_deref() == Some(worker_id),
        "swarm attempt is stale or claimed by another worker"
    );
    Ok(())
}

fn running(schedule: &Schedule) -> Result<()> {
    ensure!(
        schedule.run.status == SwarmRunStatus::Running,
        "swarm run is not running"
    );
    Ok(())
}

fn policy_revision(schedule: &Schedule, revision: i64) -> Result<()> {
    ensure!(
        schedule.policy_revision == revision,
        "swarm policy revision is stale"
    );
    Ok(())
}

fn check_revision(
    schedule: &Schedule,
    run_revision: i64,
    expected_policy_revision: i64,
) -> Result<()> {
    ensure!(
        schedule.run.revision == run_revision,
        "swarm run revision is stale"
    );
    policy_revision(schedule, expected_policy_revision)
}

fn dispatch(db: &Connection, schedule: &Schedule, attempt: Attempt) -> Result<SwarmDispatch> {
    let deadline_at = deadline_text(db, schedule.deadline)?;
    let target = node(schedule, &attempt.item.node_id)?;
    let read_only_reviewer = schedule
        .graph
        .read_only_review
        .as_ref()
        .map(|reviewers| {
            reviewers
                .iter()
                .find(|reviewer| Some(&reviewer.agent_id) == target.agent_id.as_ref())
                .cloned()
                .context("review assignment no longer matches the saved plan")
        })
        .transpose()?;
    Ok(SwarmDispatch {
        node: target.clone(),
        read_only_reviewer,
        attempt: attempt.item,
        workspace_id: schedule.graph.workspace_id.clone(),
        policy: schedule.policy.clone(),
        policy_revision: schedule.policy_revision,
        deadline_at,
        reserved_cents: attempt.reserved,
    })
}

fn deadline_text(db: &Connection, deadline: i64) -> Result<String> {
    Ok(db.query_row(
        "SELECT strftime('%Y-%m-%dT%H:%M:%SZ',?1,'unixepoch')",
        [deadline],
        |r| r.get(0),
    )?)
}

fn expire(db: &Connection, schedule: &Schedule, now: &str) -> Result<bool> {
    if !schedule.run.status.is_terminal() && epoch(db, now)? >= schedule.deadline {
        terminate(
            db,
            schedule,
            "failed",
            now,
            "swarm wall-clock budget expired",
        )?;
        bump(db, schedule, now)?;
        audit(db, schedule, "budget.expired", "scheduler", json!({}), now)?;
        return Ok(true);
    }
    Ok(false)
}

fn terminate(
    db: &Connection,
    schedule: &Schedule,
    status: &str,
    now: &str,
    reason: &str,
) -> Result<()> {
    recovery::cancel_linked_experiments(db, schedule, now)?;
    // A paired agent may already have incurred a provider charge. Count only
    // unresolved active attempts; settled results were already charged.
    db.execute(
        "UPDATE swarm_runs SET spent_cents=spent_cents + (SELECT COALESCE(SUM(a.reserved_cents),0)
           FROM swarm_attempts a WHERE a.run_id=?1 AND a.status='running'
           AND (EXISTS (SELECT 1 FROM swarm_measurement_links l
                        WHERE l.attempt_id=a.id AND l.worker_id=a.worker_id AND l.placement='agent')
                OR EXISTS (SELECT 1 FROM paired_agent_requests p WHERE p.run_id=a.run_id)))
         WHERE id=?1",
        [&schedule.run.id],
    )?;
    db.execute(
        "UPDATE swarm_measurement_links SET stage='canceling' WHERE attempt_id IN
         (SELECT id FROM swarm_attempts WHERE run_id=?1 AND status='running')",
        [&schedule.run.id],
    )?;
    db.execute(
        "UPDATE swarm_runs SET status=?1,finished_at=?2 WHERE id=?3",
        params![status, now, schedule.run.id],
    )?;
    db.execute("UPDATE swarm_attempts SET status='canceled',finished_at=?1,failure_reason=?2 WHERE run_id=?3 AND status IN ('queued','running','waiting_approval','waiting_evidence')",
        params![now,reason,schedule.run.id])?;
    db.execute(
        "UPDATE swarm_approvals SET status=?1 WHERE run_id=?2 AND status='pending'",
        params![
            if reason == "swarm wall-clock budget expired" {
                "expired"
            } else {
                "canceled"
            },
            schedule.run.id
        ],
    )?;
    Ok(())
}

fn bump(db: &Connection, schedule: &Schedule, now: &str) -> Result<()> {
    db.execute(
        "UPDATE swarm_runs SET revision=revision+1, spent_seconds=MAX(spent_seconds,MIN(?1,MAX(0,unixepoch(?2)-unixepoch(started_at)))),
         active_children=(SELECT COUNT(*) FROM swarm_attempts WHERE run_id=?3 AND status='running') WHERE id=?3",
        params![schedule.graph.budget.wall_clock_seconds as i64,now,schedule.run.id],
    )?;
    Ok(())
}

fn audit(
    db: &Connection,
    schedule: &Schedule,
    action: &str,
    actor: &str,
    detail: Value,
    now: &str,
) -> Result<()> {
    db.execute("INSERT INTO swarm_audit(id,swarm_id,run_id,action,actor_id,detail_json,at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![id("swarmaudit"),schedule.run.swarm_id,schedule.run.id,action,actor,detail.to_string(),now])?;
    Ok(())
}

fn enqueue(
    db: &Connection,
    schedule: &Schedule,
    node: &SwarmNode,
    number: u8,
    now: &str,
) -> Result<()> {
    let approval = approval_required(schedule, node);
    let attempt_id = id("swarmattempt");
    db.execute(
        "INSERT INTO swarm_attempts(id,run_id,node_id,attempt,status) VALUES(?1,?2,?3,?4,?5)",
        params![
            attempt_id,
            schedule.run.id,
            node.id,
            number,
            if approval {
                "waiting_approval"
            } else {
                "queued"
            }
        ],
    )?;
    if approval {
        queue_approval(db, schedule, node, &attempt_id, None, now)?;
    }
    Ok(())
}

fn approval_required(schedule: &Schedule, node: &SwarmNode) -> bool {
    node.kind == SwarmNodeKind::Approval
        || node.risk_class == SwarmRiskClass::R3
        || node.risk_class.level() > schedule.graph.auto_approve_through
}

fn queue_approval(
    db: &Connection,
    schedule: &Schedule,
    node: &SwarmNode,
    attempt_id: &str,
    reassigned_by: Option<&str>,
    now: &str,
) -> Result<String> {
    let mut scope = json!({"nodeId":node.id,"attemptId":attempt_id,"policyRevision":schedule.policy_revision,
            "topology":node.topology,"hostId":node.host_id,"agentId":node.agent_id,"provider":node.provider,
            "experimentId":node.experiment_id,"kind":node.kind,"reservedCents":node.reserved_cents,
            "prompt":node.prompt});
    if let Some(actor) = reassigned_by {
        scope["reassignedBy"] = json!(actor);
    }
    if let Some(target) = &node.paired_measurement {
        scope["pairedMeasurement"] = serde_json::to_value(target)?;
    }
    if node.is_paired_hub_measurement() {
        scope["hubMeasurement"] = serde_json::to_value(&node.hub_measurement)?;
    }
    if let Some(target) = &node.paired_agent {
        scope["pairedAgent"] = serde_json::to_value(target)?;
    }
    let approval = id("swarmapproval");
    db.execute(
            "INSERT INTO swarm_approvals(id,run_id,node_id,risk_class,action,requested_scope,status,expires_at,created_at,attempt_id)
             VALUES(?1,?2,?3,?4,?9,?5,'pending',?6,?7,?8)",
            params![approval,schedule.run.id,node.id,enum_text(&node.risk_class)?,scope.to_string(),deadline_text(db,schedule.deadline)?,now,attempt_id,
              if node.kind==SwarmNodeKind::Approval {"review"} else {"dispatch"}],
        )?;
    Store::queue_workflow_review(
        db,
        "swarm_approval",
        &schedule.graph.workspace_id,
        &schedule.run.id,
    )?;
    Ok(approval)
}

fn reconcile(db: &Connection, schedule: &Schedule, now: &str) -> Result<()> {
    if schedule.run.status != SwarmRunStatus::Running {
        return Ok(());
    }
    let latest = attempts(db, &schedule.run.id)?;
    if schedule.graph.nodes.iter().all(|node| {
        latest
            .get(&node.id)
            .is_some_and(|item| item.item.status == "completed")
    }) {
        db.execute(
            "UPDATE swarm_runs SET status='completed',finished_at=?1 WHERE id=?2",
            params![now, schedule.run.id],
        )?;
        return Ok(());
    }
    let mut enqueued = false;
    for target in &schedule.graph.nodes {
        if !latest.contains_key(&target.id) && dependencies_done(target, &latest) {
            enqueue(db, schedule, target, 1, now)?;
            enqueued = true;
        }
    }
    if !enqueued
        && !schedule.graph.nodes.iter().any(|node| {
            latest.get(&node.id).is_some_and(|a| {
                matches!(
                    a.item.status.as_str(),
                    "queued" | "running" | "waiting_approval" | "waiting_evidence"
                ) || a.can_retry(node)
            })
        })
    {
        terminate(db, schedule, "failed", now, "swarm cannot advance")?;
    }
    Ok(())
}

fn can_override(attempt: &Attempt, actor: &SwarmActor) -> bool {
    actor.role == CollaborationRole::Admin
        && swarm_identifier(&actor.id)
        && attempt.handoff.as_deref() != Some(&actor.id)
        && attempt.worker.as_deref() != Some(&actor.id)
}

fn pending_evidence(
    db: &Connection,
    attempt_id: &str,
    expected_policy_revision: i64,
) -> Result<(Schedule, Attempt)> {
    let attempt = find_attempt(db, attempt_id)?;
    let schedule = load(db, &attempt.item.run_id)?;
    policy_revision(&schedule, expected_policy_revision)?;
    running(&schedule)?;
    ensure!(
        attempt.item.status == "waiting_evidence",
        "swarm attempt is stale or is not awaiting evidence"
    );
    Ok((schedule, attempt))
}

fn evaluation_verdicts(db: &Connection, attempt: &SwarmAttempt) -> Result<(u16, u16)> {
    Ok(db.query_row(
        &format!(
            "{EVALUATION_OVERRIDES}
             SELECT count(*), count(*) FILTER(WHERE e.passed=0 AND o.evaluation_id IS NULL)
             FROM swarm_evaluations e
             LEFT JOIN overrides o ON o.attempt_id=e.attempt_id AND o.evaluation_id=e.id
             WHERE e.run_id=?1 AND e.attempt_id=?2 AND e.blocking=1"
        ),
        params![attempt.run_id, attempt.id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn evidence_done(db: &Connection, schedule: &Schedule, attempt: &Attempt, now: &str) -> Result<()> {
    let target = node(schedule, &attempt.item.node_id)?;
    let mut stmt = db.prepare("SELECT kind FROM swarm_artifacts WHERE attempt_id=?1")?;
    let kinds = stmt
        .query_map([&attempt.item.id], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !target.required_artifacts.iter().all(|kind| {
        kinds.contains(kind) || (kind == "test-report" && kinds.iter().any(|k| k == "test"))
    }) {
        return Ok(());
    }
    let (reviewed, unresolved) = evaluation_verdicts(db, &attempt.item)?;
    if unresolved > 0
        || (reviewed == 0 && (schedule.graph.evaluator_required || attempt.handoff.is_some()))
    {
        return Ok(());
    }
    db.execute(
        "UPDATE swarm_attempts SET status='completed',finished_at=?1 WHERE id=?2",
        params![now, attempt.item.id],
    )?;
    reconcile(db, schedule, now)
}
