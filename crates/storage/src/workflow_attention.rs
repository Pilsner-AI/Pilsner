use crate::Store;
use anyhow::Result;
use rusqlite::params;

const MAX_ROWS: usize = 101;

/// One kind of pending review for a workflow run, without its evidence or reasons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowAttention {
    pub workspace_id: String,
    pub kind: String,
    pub subject_id: String,
    pub run_id: String,
    pub title: String,
    pub count: i64,
    /// UTC timestamp of the newest outstanding item in this group.
    pub since: String,
}

impl Store {
    /// Derive only coarse notices from the exact local receipt; never return evidence or reasons.
    pub fn hub_workflow_notices(
        &self,
        run: &str,
        workspace: &str,
        kind: pilsner_domain::hub_outcome::WorkflowKind,
        now: &str,
    ) -> Result<Vec<pilsner_domain::hub_outcome::WorkflowNotice>> {
        use pilsner_domain::hub_outcome::{WorkflowKind, WorkflowNotice};
        let swarm = kind == WorkflowKind::Swarm;
        let mut notices = Vec::with_capacity(3);
        if self
            .workflow_reviews(now, 2, swarm, !swarm, Some(run))?
            .iter()
            .any(|row| row.workspace_id == workspace)
        {
            notices.push(WorkflowNotice::ReviewNeeded);
        }
        let (budget, evaluator): (bool, bool) = if swarm {
            let overrides = crate::swarm_receipt::EVALUATION_OVERRIDES;
            self.0.query_row(&format!("{overrides}
                SELECT EXISTS(
                    SELECT 1 FROM swarm_runs r JOIN swarms s ON s.id=r.swarm_id
                    JOIN swarm_audit a ON a.run_id=r.id AND a.swarm_id=s.id
                    WHERE r.id=?1 AND s.workspace_id=?2 AND r.status='failed' AND a.action='budget.expired'),
                EXISTS(
                    SELECT 1 FROM swarm_runs r JOIN swarms s ON s.id=r.swarm_id
                    JOIN workspaces w ON w.id=s.workspace_id
                    JOIN swarm_schedules sr ON sr.run_id=r.id
                    JOIN swarm_attempts a ON a.run_id=r.id
                    JOIN swarm_evaluations e ON e.attempt_id=a.id AND e.run_id=r.id
                    LEFT JOIN overrides o ON o.attempt_id=a.id AND o.evaluation_id=e.id
                    WHERE r.id=?1 AND s.workspace_id=?2 AND r.status='running' AND w.archived=0
                      AND sr.deadline_epoch>unixepoch(?3) AND a.status='waiting_evidence'
                      AND e.blocking=1 AND e.passed=0 AND o.evaluation_id IS NULL
                      AND NOT EXISTS(SELECT 1 FROM swarm_attempts newer
                         WHERE newer.run_id=r.id AND newer.node_id=a.node_id AND newer.attempt>a.attempt))"),
                params![run,workspace,now], |row| Ok((row.get(0)?,row.get(1)?)))?
        } else {
            self.0.query_row(
                "SELECT
                  EXISTS(SELECT 1 FROM experiment_runs r JOIN experiments e ON e.id=r.experiment_id
                    JOIN experiment_attempts a ON a.run_id=r.id AND a.attempt=r.attempt_count
                    WHERE r.id=?1 AND e.workspace_id=?2 AND r.status='crashed'
                      AND a.failure_reason='Experiment time budget exhausted'),
                  EXISTS(SELECT 1 FROM experiment_runs r JOIN experiments e ON e.id=r.experiment_id
                    JOIN experiment_attempts a ON a.run_id=r.id AND a.attempt=r.attempt_count
                    WHERE r.id=?1 AND e.workspace_id=?2 AND r.status='crashed'
                      AND a.failure_reason='Evaluation failed. Verify the committed inputs, protected evaluator and host sandbox.')",
                params![run,workspace], |row| Ok((row.get(0)?,row.get(1)?)))?
        };
        if budget {
            notices.push(WorkflowNotice::BudgetExhausted);
        }
        if evaluator {
            notices.push(WorkflowNotice::EvaluatorBlocked);
        }
        Ok(notices)
    }

    /// List live workflow reviews for an already authorized host owner.
    pub fn workflow_attention(&self, now: &str, limit: usize) -> Result<Vec<WorkflowAttention>> {
        self.visible_workflow_attention(now, limit, true, true)
    }

    /// Restrict the source sets before applying the shared limit. An unreadable
    /// category must not hide older reviews or affect the continuation flag.
    pub fn visible_workflow_attention(
        &self,
        now: &str,
        limit: usize,
        read_swarms: bool,
        read_research: bool,
    ) -> Result<Vec<WorkflowAttention>> {
        self.workflow_reviews(now, limit, read_swarms, read_research, None)
    }

    /// Revalidate an outbox scope against live reviews, even if the run is
    /// older than the first inbox page. A run can have two Swarm categories.
    pub fn workflow_review_for_push(
        &self,
        now: &str,
        event: &crate::MobilePushEvent,
    ) -> Result<Option<WorkflowAttention>> {
        let (kind, swarm) = match event.kind.as_str() {
            "swarm_approval" => ("swarmApproval", true),
            "swarm_evidence" => ("swarmEvidence", true),
            "experiment_review" => ("experimentReview", false),
            _ => return Ok(None),
        };
        Ok(self
            .workflow_reviews(now, 2, swarm, !swarm, Some(&event.resource_id))?
            .into_iter()
            .find(|row| row.kind == kind && row.workspace_id == event.workspace_id))
    }

    fn workflow_reviews(
        &self,
        now: &str,
        limit: usize,
        read_swarms: bool,
        read_research: bool,
        only_run: Option<&str>,
    ) -> Result<Vec<WorkflowAttention>> {
        let mut statement = self.0.prepare_cached(
            "WITH live_swarms AS (
                SELECT r.id AS run_id, s.id AS subject_id, s.workspace_id, s.title
                FROM swarm_runs r
                JOIN swarm_schedules sr ON sr.run_id=r.id
                JOIN swarms s ON s.id=r.swarm_id
                JOIN workspaces w ON w.id=s.workspace_id
                WHERE ?3 AND r.status='running' AND w.archived=0 AND sr.deadline_epoch>unixepoch(?1)
                  AND (?5 IS NULL OR r.id=?5)
            ), waiting_swarm AS (
                SELECT s.*, a.id AS attempt_id, a.status, a.node_id, a.finished_at
                FROM live_swarms s JOIN swarm_attempts a ON a.run_id=s.run_id
                WHERE a.status IN ('waiting_approval','waiting_evidence')
                  AND NOT EXISTS (
                      SELECT 1 FROM swarm_attempts newer
                      WHERE newer.run_id=a.run_id AND newer.node_id=a.node_id
                        AND newer.attempt>a.attempt
                  )
            ), pending AS (
                SELECT t.workspace_id, 'swarmApproval' AS kind, t.subject_id, t.run_id, t.title,
                       a.created_at AS at
                FROM waiting_swarm t
                JOIN swarm_approvals a
                  ON a.attempt_id=t.attempt_id AND a.run_id=t.run_id AND a.node_id=t.node_id
                WHERE t.status='waiting_approval' AND a.status='pending'
                  AND unixepoch(a.expires_at)>unixepoch(?1)
                UNION ALL
                SELECT workspace_id, 'swarmEvidence', subject_id, run_id, title, finished_at
                FROM waiting_swarm WHERE status='waiting_evidence'
                UNION ALL
                SELECT e.workspace_id, 'experimentReview', e.id, r.id, e.title, a.finished_at
                FROM experiment_runs r
                JOIN experiments e ON e.id=r.experiment_id
                JOIN workspaces w ON w.id=e.workspace_id
                JOIN experiment_attempts a ON a.run_id=r.id AND a.attempt=r.attempt_count
                WHERE ?4 AND w.archived=0 AND r.status='paused' AND a.status='measured'
                  AND (?5 IS NULL OR r.id=?5)
                  AND a.candidate_revision IS NOT NULL AND a.metric_value IS NOT NULL
                  AND a.decision IS NULL
            ), dated AS (
                SELECT workspace_id, kind, subject_id, run_id, title,
                       strftime('%Y-%m-%dT%H:%M:%fZ',at) AS since
                FROM pending
            )
            SELECT workspace_id, kind, subject_id, run_id, title, count(*), max(since) AS newest
            FROM dated WHERE since IS NOT NULL
            GROUP BY kind, run_id, subject_id, workspace_id, title
            ORDER BY newest DESC, kind, run_id
            LIMIT ?2",
        )?;
        let rows = statement.query_map(
            params![
                now,
                limit.min(MAX_ROWS) as i64,
                read_swarms,
                read_research,
                only_run
            ],
            |row| {
                Ok(WorkflowAttention {
                    workspace_id: row.get(0)?,
                    kind: row.get(1)?,
                    subject_id: row.get(2)?,
                    run_id: row.get(3)?,
                    title: row.get(4)?,
                    count: row.get(5)?,
                    since: row.get(6)?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
