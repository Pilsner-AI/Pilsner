//! Bind paired agent requests to owner-authored runs and persist source observations.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PairedAgentRequest {
    pub workspace_id: String,
    pub swarm_id: String,
    pub device_id: String,
    pub membership_id: String,
    pub membership_revision: i64,
    pub source_host_id: String,
    pub source_run_id: String,
    pub source_attempt_id: String,
    pub source_worker_id: String,
    pub request_id: String,
    pub binding: String,
    pub expected_definition_digest: String,
    pub expected_policy_revision: i64,
    pub deadline_epoch: i64,
    pub reserved_cents: u64,
}

impl PairedAgentRequest {
    fn validate(&self, now: i64) -> Result<()> {
        ensure!(
            [
                &self.workspace_id,
                &self.swarm_id,
                &self.device_id,
                &self.membership_id,
                &self.source_host_id,
                &self.source_run_id,
                &self.source_attempt_id,
                &self.source_worker_id,
                &self.request_id
            ]
            .iter()
            .all(|v| swarm_identifier(v))
                && self.device_id != "local-owner"
                && self.membership_revision > 0
                && self.expected_policy_revision > 0
                && swarm_binding(&self.binding)
                && swarm_binding(&self.expected_definition_digest)
                && self.reserved_cents <= 10_000_000
                && self.deadline_epoch <= now + 86_400,
            "invalid paired agent request"
        );
        Ok(())
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct PairedAgentReceipt {
    pub request: PairedAgentRequest,
    pub run_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PairedAgentStage {
    Running,
    Review,
    Unconfirmed,
    Canceled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PairedAgentOutcome {
    Completed {
        spent_cents: u64,
    },
    Failed {
        spent_cents: u64,
    },
    Unconfirmed,
    /// A live worker proved it never sent the launch operation.
    NotSent,
}

fn receipt(row: Option<(String, Option<String>)>) -> Result<Option<PairedAgentReceipt>> {
    row.map(|(request, run_id)| {
        Ok(PairedAgentReceipt {
            request: serde_json::from_str(&request)?,
            run_id,
        })
    })
    .transpose()
}

pub(super) fn request_by_key(
    db: &Connection,
    swarm: &str,
    device: &str,
    request_id: &str,
) -> Result<Option<PairedAgentReceipt>> {
    receipt(db.query_row(
        "SELECT request_json,run_id FROM paired_agent_requests WHERE swarm_id=?1 AND device_id=?2 AND request_id=?3",
        params![swarm, device, request_id], |r| Ok((r.get(0)?, r.get(1)?)),
    ).optional()?)
}

pub(super) fn request_by_run(db: &Connection, run: &str) -> Result<Option<PairedAgentReceipt>> {
    receipt(
        db.query_row(
            "SELECT request_json,run_id FROM paired_agent_requests WHERE run_id=?1",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?,
    )
}

pub(super) fn require_current_membership(
    db: &Connection,
    request: &PairedAgentRequest,
    now: &str,
) -> Result<()> {
    let live = db
        .prepare_cached(
            "SELECT 1 FROM collaboration_memberships m
         JOIN swarms s ON s.workspace_id=m.workspace_id AND s.id=?1
         JOIN workspaces w ON w.id=m.workspace_id AND w.archived=0
         WHERE m.subject_id=?2 AND m.workspace_id=?3 AND m.id=?4 AND m.revision=?5
           AND m.subject_kind='device' AND m.revoked=0 AND m.role IN ('admin','editor')
           AND (m.expires_at IS NULL OR unixepoch(m.expires_at)>unixepoch(?6))",
        )?
        .exists(params![
            request.swarm_id,
            request.device_id,
            request.workspace_id,
            request.membership_id,
            request.membership_revision,
            now
        ])?;
    ensure!(live, "paired agent membership changed or is unavailable");
    Ok(())
}

pub(super) fn insert_request(
    db: &Connection,
    request: &PairedAgentRequest,
    run: Option<&str>,
) -> Result<()> {
    db.execute(
        "INSERT INTO paired_agent_requests(swarm_id,device_id,request_id,deadline_epoch,request_json,run_id)
         VALUES(?1,?2,?3,?4,?5,?6)",
        params![request.swarm_id, request.device_id, request.request_id, request.deadline_epoch,
            serde_json::to_string(request)?, run],
    )?;
    Ok(())
}

impl Store {
    pub fn paired_agent_candidates(&self, device: &str, limit: usize) -> Result<Vec<String>> {
        let mut stmt = self.0.prepare(
            "SELECT s.id FROM collaboration_memberships m
             JOIN workspaces w ON w.id=m.workspace_id AND w.archived=0
             JOIN swarms s ON s.workspace_id=w.id AND s.owner_id='local-owner'
             JOIN swarm_policies p ON p.swarm_id=s.id
             WHERE m.subject_id=?1 AND m.subject_kind='device' AND m.revoked=0
               AND m.role IN ('admin','editor') AND (m.expires_at IS NULL OR unixepoch(m.expires_at)>unixepoch())
               AND json_extract(p.policy_json,'$.allowPairedAgentRequests')=1
             ORDER BY s.id LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![device, limit.min(128) as i64], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn paired_agent_request(
        &self,
        swarm: &str,
        device: &str,
        request_id: &str,
    ) -> Result<Option<PairedAgentReceipt>> {
        request_by_key(&self.0, swarm, device, request_id)
    }

    pub fn paired_agent_request_for_run(&self, run: &str) -> Result<Option<PairedAgentReceipt>> {
        request_by_run(&self.0, run)
    }

    pub fn start_paired_agent_request(
        &mut self,
        request: &PairedAgentRequest,
        now: &str,
    ) -> Result<SwarmRun> {
        request.validate(epoch(&self.0, now)?)?;
        self.start_swarm_scoped(
            &request.swarm_id,
            &SwarmActor {
                id: request.device_id.clone(),
                role: CollaborationRole::Editor,
            },
            &request.request_id,
            request.expected_policy_revision,
            now,
            StartBinding::Agent(request),
        )
    }

    pub fn cancel_unstarted_paired_agent_request(
        &mut self,
        request: &PairedAgentRequest,
        now: &str,
    ) -> Result<()> {
        let tx = self.0.transaction_with_behavior(Immediate)?;
        let timestamp = epoch(&tx, now)?;
        request.validate(timestamp)?;
        ensure!(
            request.deadline_epoch > timestamp,
            "paired agent deadline expired"
        );
        if let Some(saved) = request_by_key(
            &tx,
            &request.swarm_id,
            &request.device_id,
            &request.request_id,
        )? {
            ensure!(
                saved.request == *request && saved.run_id.is_none(),
                "paired agent request already exists or changed"
            );
            return Ok(());
        }
        require_current_membership(&tx, request, now)?;
        tx.execute(
            "DELETE FROM paired_agent_requests WHERE run_id IS NULL AND deadline_epoch <= ?1",
            [timestamp],
        )?;
        let pending: u32 = tx.query_row(
            "SELECT COUNT(*) FROM paired_agent_requests WHERE device_id=?1 AND run_id IS NULL",
            [&request.device_id],
            |r| r.get(0),
        )?;
        ensure!(pending < 128, "too many unclaimed paired agent stops");
        insert_request(&tx, request, None)?;
        tx.commit()?;
        Ok(())
    }

    pub fn paired_agent_pin(&self, attempt: &str, worker: &str) -> Result<Option<String>> {
        self.paired_remote_pin(attempt, worker, "agent")
    }

    pub fn observe_paired_agent(
        &mut self,
        attempt: &str,
        worker: &str,
        remote: Option<&str>,
        stage: PairedAgentStage,
    ) -> Result<()> {
        ensure!(
            remote.is_none_or(swarm_identifier),
            "invalid paired agent run"
        );
        self.observe_paired_remote(
            attempt,
            worker,
            remote,
            match stage {
                PairedAgentStage::Running => "running",
                PairedAgentStage::Review => "review",
                PairedAgentStage::Unconfirmed => "unconfirmed",
                PairedAgentStage::Canceled => "canceled",
            },
            "agent",
        )
    }

    pub fn settle_paired_agent(
        &mut self,
        attempt: &str,
        expected_policy_revision: i64,
        worker: &str,
        remote: Option<&str>,
        outcome: PairedAgentOutcome,
        now: &str,
    ) -> Result<SwarmRun> {
        ensure!(
            match outcome {
                PairedAgentOutcome::NotSent => remote.is_none(),
                PairedAgentOutcome::Unconfirmed => remote.is_none_or(swarm_identifier),
                _ => remote.is_some_and(swarm_identifier),
            },
            "paired agent settlement requires its exact destination run"
        );
        let task = self.read_swarm_dispatch_claim(attempt, expected_policy_revision, worker)?;
        let (success, spent_cents, failure_reason) = match outcome {
            PairedAgentOutcome::Completed { spent_cents } => (true, spent_cents, None),
            PairedAgentOutcome::Failed { spent_cents } => (
                false,
                spent_cents,
                Some("Destination agent step failed".into()),
            ),
            PairedAgentOutcome::NotSent => (
                false,
                0,
                Some("No paired agent launch was sent to the destination".into()),
            ),
            PairedAgentOutcome::Unconfirmed => (
                false,
                task.reserved_cents,
                Some("Destination agent step could not be confirmed".into()),
            ),
        };
        self.finish_swarm_attempt_scoped(
            attempt,
            expected_policy_revision,
            worker,
            &SwarmAttemptResult {
                success,
                spent_cents,
                failure_reason,
                summary: None,
                metrics: Default::default(),
            },
            now,
            Some(PairedSettlement::Agent(remote, outcome)),
        )
    }

    pub fn paired_agent_states(&self, run: &str) -> Result<Vec<Value>> {
        self.paired_remote_states(run, "agent")
    }

    pub fn pending_paired_agents(&self) -> Result<Vec<(SwarmDispatch, String)>> {
        self.paired_claims(false, "agent")
    }

    pub fn pending_agent_stops(&self) -> Result<Vec<(SwarmDispatch, String)>> {
        self.paired_claims(true, "agent")
    }
}
