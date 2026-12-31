//! Low-risk dispatch review using a host-authenticated direct parent identity.
use super::*;

const LIMIT: usize = 32;

struct Pending {
    id: String,
    expires: String,
    status: String,
    decided_by: Option<String>,
    action: String,
    scope: Value,
}

impl Store {
    /// Controls issuance of a launch proof; the review still rechecks the
    /// exact live run and its current policy when used.
    pub fn swarm_parent_review_enabled(&self, workspace: &str) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM swarms s JOIN swarm_policies p ON p.swarm_id=s.id
            WHERE s.workspace_id=?1 AND json_type(p.policy_json,'$.allowParentReview')='true')",
            [workspace],
            |r| r.get(0),
        )?)
    }

    pub fn swarm_parent_reviews(
        &self,
        workspace: &str,
        parent: &str,
        now: &str,
    ) -> Result<Vec<SwarmParentReview>> {
        let now_epoch = epoch(&self.0, now)?;
        let mut statement = self.0.prepare(
            "SELECT a.id,a.attempt_id,r.id FROM swarm_approvals a
             JOIN swarm_attempts t ON t.id=a.attempt_id AND t.run_id=a.run_id
             JOIN swarm_runs r ON r.id=a.run_id
             JOIN swarms s ON s.id=r.swarm_id
             JOIN swarm_schedules sr ON sr.run_id=r.id
             JOIN swarm_policies p ON p.swarm_id=s.id
             JOIN agents child ON child.id=json_extract(a.requested_scope,'$.agentId')
             WHERE s.workspace_id=?1 AND child.workspace_id=?1 AND child.parent_id=?2
             AND child.archived=0 AND child.status!='closed' AND child.id!=?2
             AND a.status='pending' AND a.action='dispatch' AND a.risk_class IN ('r0','r1')
             AND t.status='waiting_approval' AND r.status='running'
             AND unixepoch(a.expires_at)>?3 AND sr.deadline_epoch>?3
             AND json_type(p.policy_json,'$.allowParentReview')='true'
             AND json_type(sr.policy_json,'$.allowParentReview')='true'
             ORDER BY a.expires_at,a.id LIMIT 128",
        )?;
        let mut visible = Vec::new();
        for row in statement.query_map(params![workspace, parent, now_epoch], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })? {
            let (approval_id, attempt_id, run_id) = row?;
            let schedule = load(&self.0, &run_id)?;
            let attempt = find_attempt(&self.0, &attempt_id)?;
            let Some(approval) = pending(&self.0, &approval_id, &attempt)? else {
                continue;
            };
            if let Ok(review) = eligible(
                &self.0, &schedule, &attempt, &approval, workspace, parent, now_epoch,
            ) {
                visible.push(review);
                if visible.len() == LIMIT {
                    break;
                }
            }
        }
        Ok(visible)
    }

    pub fn decide_swarm_parent_review(
        &mut self,
        workspace: &str,
        parent: &str,
        decision: &SwarmParentDecision,
        now: &str,
    ) -> Result<()> {
        reason(&decision.reason)?;
        ensure!(
            decision.reason.len() <= 512,
            "parent review reason exceeds 512 bytes"
        );
        let review = &decision.review;
        let tx = self.0.transaction_with_behavior(Immediate)?;
        let available = || anyhow::anyhow!("swarm parent review is unavailable or stale");
        let attempt = find_attempt(&tx, &review.attempt_id).map_err(|_| available())?;
        let schedule = load(&tx, &attempt.item.run_id).map_err(|_| available())?;
        if schedule.graph.workspace_id != workspace {
            return Err(available());
        }
        let Some(approval) = pending(&tx, &review.approval_id, &attempt)? else {
            return Err(available());
        };
        let timestamp = epoch(&tx, now)?;
        let eligibility = eligible(
            &tx, &schedule, &attempt, &approval, workspace, parent, timestamp,
        );
        if !eligibility.is_ok_and(|current| current == *review) {
            let replay = approval.decided_by.as_deref() == Some(parent)
                && matches!(approval.status.as_str(), "approved" | "rejected");
            // Record authenticated attempts against a real approval in the
            // launch workspace; never echo its scope or the submitted text.
            audit(
                &tx,
                &schedule,
                if replay {
                    "approval.parent.replay"
                } else {
                    "approval.parent.refused"
                },
                parent,
                json!({"approvalId":approval.id,"attemptId":attempt.item.id,"approved":decision.approve}),
                now,
            )?;
            tx.commit()?;
            return Err(available());
        }
        tx.execute(
            "UPDATE swarm_approvals SET status=?1,actor_id=?2,reason=?3 WHERE id=?4",
            params![
                if decision.approve {
                    "approved"
                } else {
                    "rejected"
                },
                parent,
                decision.reason,
                approval.id
            ],
        )?;
        tx.execute(
            "UPDATE swarm_attempts SET status=?1,finished_at=?2,failure_reason=?3 WHERE id=?4",
            params![
                if decision.approve { "queued" } else { "failed" },
                (!decision.approve).then_some(now),
                (!decision.approve).then_some("parent review rejected"),
                attempt.item.id
            ],
        )?;
        // Parent review is an opt-in dispatch decision, never a human vote.
        audit(
            &tx,
            &schedule,
            "approval.parent.decide",
            parent,
            json!({"approvalId":approval.id,"attemptId":attempt.item.id,"childAgentId":review.child_agent_id,
                "runRevision":review.run_revision,"policyRevision":review.policy_revision,
                "approved":decision.approve,"reason":decision.reason}),
            now,
        )?;
        reconcile(&tx, &schedule, now)?;
        bump(&tx, &schedule, now)?;
        tx.commit()?;
        Ok(())
    }
}

fn pending(db: &Connection, id: &str, attempt: &Attempt) -> Result<Option<Pending>> {
    type Stored = (String, String, Option<String>, String, String);
    let row: Option<Stored> = db
        .query_row(
            "SELECT status,expires_at,actor_id,action,requested_scope FROM swarm_approvals
         WHERE id=?1 AND attempt_id=?2 AND run_id=?3 AND node_id=?4",
            params![
                id,
                attempt.item.id,
                attempt.item.run_id,
                attempt.item.node_id
            ],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    row.map(|(status, expires, decided_by, action, scope)| {
        Ok(Pending {
            id: id.to_owned(),
            status,
            expires,
            decided_by,
            action,
            scope: serde_json::from_str(&scope)?,
        })
    })
    .transpose()
}

fn eligible(
    db: &Connection,
    schedule: &Schedule,
    attempt: &Attempt,
    approval: &Pending,
    workspace: &str,
    parent: &str,
    now: i64,
) -> Result<SwarmParentReview> {
    let (current, revision) = read_policy(db, &schedule.run.swarm_id)?;
    ensure!(
        current.allow_parent_review
            && current == schedule.policy
            && revision == schedule.policy_revision
            && !current.network_allowed
            && current.external_destinations.is_empty(),
        "swarm parent review policy does not allow this operation"
    );
    running(schedule)?;
    ensure!(
        schedule.graph.workspace_id == workspace
            && now < schedule.deadline
            && now < epoch(db, &approval.expires)?
            && attempt.item.status == "waiting_approval"
            && attempt.worker.is_none()
            && approval.status == "pending"
            && approval.action == "dispatch"
            && approval.scope["policyRevision"] == revision
            && approval.scope["attemptId"] == attempt.item.id,
        "swarm parent review is not pending"
    );
    let target = node(schedule, &attempt.item.node_id)?;
    let child = target
        .agent_id
        .as_deref()
        .context("missing assigned child")?;
    ensure!(
        child != parent
            && parent != schedule.starter
            && parent != schedule.graph.owner_id
            && approval.scope.get("reassignedBy").is_none()
            && approval.scope["agentId"] == child
            && target.risk_class.level() <= 1
            && target.topology == SwarmTopology::Local
            && target.host_id.is_none()
            && target.experiment_id.is_none()
            && target.prompt.is_some()
            && matches!(target.kind, SwarmNodeKind::Analysis | SwarmNodeKind::Review),
        "swarm dispatch requires human review"
    );
    let direct: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM agents c JOIN agents p ON p.id=c.parent_id
         WHERE p.id=?1 AND c.id=?2 AND p.workspace_id=?3 AND c.workspace_id=?3
         AND p.archived=0 AND c.archived=0 AND p.status='running' AND c.status!='closed')",
        params![parent, child, workspace],
        |row| row.get(0),
    )?;
    let independent_votes: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_approval_votes WHERE approval_id=?1)",
        [&approval.id],
        |row| row.get(0),
    )?;
    ensure!(
        direct && !independent_votes,
        "swarm dispatch requires human review"
    );
    validate_target(db, workspace, &current, target)?;
    let provider = target.provider.as_ref().context("missing fixed provider")?;
    let reserved: u32 = db.query_row(
        "SELECT COALESCE(SUM(reserved_cents),0) FROM swarm_attempts WHERE run_id=?1 AND status='running'",
        [&schedule.run.id], |row| row.get(0),
    )?;
    ensure!(
        (provider == "mock" || target.reserved_cents > 0)
            && approval.scope["reservedCents"] == target.reserved_cents
            && approval.scope["provider"] == provider.as_str()
            && schedule
                .run
                .spent_cents
                .saturating_add(u64::from(reserved))
                .saturating_add(target.reserved_cents)
                <= schedule.graph.budget.provider_budget_cents,
        "swarm approval exceeds its frozen provider budget"
    );
    Ok(SwarmParentReview {
        approval_id: approval.id.clone(),
        attempt_id: attempt.item.id.clone(),
        run_id: schedule.run.id.clone(),
        child_agent_id: child.into(),
        node_kind: target.kind,
        risk_class: target.risk_class,
        provider: provider.clone(),
        reserved_cents: target.reserved_cents,
        run_revision: schedule.run.revision,
        policy_revision: revision,
        expires_at: approval.expires.clone(),
    })
}
