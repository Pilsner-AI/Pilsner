//! Hub leases rotate. A reservation belongs to the immutable request, not its lease.
use super::*;
use sha2::{Digest, Sha256};

#[derive(Serialize, Deserialize, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
pub struct HubSwarmRequest {
    pub origin: String,
    pub worker: Uuid,
    pub run: Uuid,
    pub trigger: String,
    pub revision: i64,
    pub schedule: String,
    pub target: Target,
}

impl HubSwarmRequest {
    pub fn key(&self) -> Result<String> {
        ensure!(
            !self.worker.is_nil()
                && !self.run.is_nil()
                && self.revision > 0
                && !self.origin.is_empty()
                && !self.trigger.is_empty()
                && !self.schedule.is_empty()
                && matches!(self.target, Target::Swarm { .. }),
            "invalid Hub Swarm request"
        );
        let hash = Sha256::digest(serde_json::to_vec(self)?);
        Ok(format!(
            "automation-hub-{}",
            base16ct::lower::encode_string(&hash)
        ))
    }
}

pub enum HubSwarmReservation {
    Start(Box<Invocation>),
    Reconcile,
}

impl Store {
    pub fn reserve_hub_swarm(
        &mut self,
        request: &HubSwarmRequest,
        now: i64,
    ) -> Result<HubSwarmReservation> {
        let key = request.key()?;
        let lock = self.lock("dispatch.lock")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        mark_uncertain(&tx)?;
        let schedule = get(&tx, &request.schedule)?;
        ensure!(
            schedule.spec.target == request.target,
            "Hub Swarm target changed"
        );
        let known: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM schedule_runs WHERE invocation=?1)
             OR EXISTS(SELECT 1 FROM hub_swarm_reports WHERE invocation=?1)",
            [&key],
            |row| row.get(0),
        )?;
        if known {
            tx.commit()?;
            return Ok(HubSwarmReservation::Reconcile);
        }
        ensure!(
            schedule.enabled && !schedule.completed(now),
            "Hub Swarm schedule inactive"
        );
        tx.execute(
            "DELETE FROM hub_swarm_reports WHERE created_at<?1",
            [now - 86400 * 7],
        )?;
        let count: i64 = tx.query_row("SELECT count(*) FROM hub_swarm_reports", [], |row| {
            row.get(0)
        })?;
        ensure!(count < 1024, "Hub Swarm report queue full");
        // Reserve the quota and its report atomically. The local owner permit
        // and Hub binding authorize the start, never a generic timer token.
        reserve(&tx, &schedule, now, now, &key, Reservation::Hub)?;
        tx.execute(
            "INSERT INTO hub_swarm_reports(invocation,request,created_at,retry_at)
                    VALUES(?1,?2,?3,?4)",
            params![key, serde_json::to_string(request)?, now, now + 5],
        )?;
        tx.commit()?;
        Ok(HubSwarmReservation::Start(Box::new(Invocation {
            schedule,
            key,
            dispatch_token: None,
            _lock: lock,
        })))
    }

    /// A report can outlive the schedule. Hold the same lock as a start while
    /// choosing work so that a live invocation cannot be mistaken for a crash.
    pub fn next_swarm_report(home: &Path, now: i64) -> Result<Option<HubSwarmRequest>> {
        let dir = home.join("automation");
        let path = dir.join("schedules.db");
        if !dir.symlink_metadata().is_ok_and(|m| m.is_dir())
            || !path.symlink_metadata().is_ok_and(|m| m.is_file())
        {
            return Ok(None);
        }
        let db = Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        let version = db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?;
        if !(8..=SCHEMA_VERSION).contains(&version)
            || !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM hub_swarm_reports WHERE retry_at<=?1)",
                [now],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(None);
        }
        drop(db);
        let mut store = Self::open(home)?;
        let _lock = store.lock("dispatch.lock")?;
        let tx = store
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM hub_swarm_reports WHERE created_at<?1",
            [now - 86400 * 7],
        )?;
        let pending: Option<(String, String, i64)> = tx
            .query_row(
                "SELECT invocation,request,created_at FROM hub_swarm_reports
             WHERE retry_at<=?1 ORDER BY retry_at,invocation LIMIT 1",
                [now],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((key, record, created)) = pending else {
            tx.commit()?;
            return Ok(None);
        };
        let backoff = ((now - created) / 2).clamp(5, 300);
        tx.execute(
            "UPDATE hub_swarm_reports SET retry_at=?2 WHERE invocation=?1",
            params![key, now + backoff],
        )?;
        tx.commit()?;
        let request: HubSwarmRequest = serde_json::from_str(&record)?;
        ensure!(key == request.key()?, "Hub Swarm report scope changed");
        Ok(Some(request))
    }

    pub fn acknowledge_swarm_report(
        &mut self,
        request: &HubSwarmRequest,
        receipt: Option<&str>,
        now: i64,
    ) -> Result<()> {
        let key = request.key()?;
        ensure!(
            receipt.is_none_or(history::swarm_run_id),
            "invalid Hub Swarm receipt"
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let status = if receipt.is_some() {
            "accepted"
        } else {
            "unknown"
        };
        tx.execute(
            "UPDATE schedule_runs SET status=?2,ended=?3,swarm_run_id=?4,workspace_id=?5
                     WHERE invocation=?1 AND status IN ('started','unknown')",
            params![
                key,
                status,
                now,
                receipt,
                match &request.target {
                    Target::Swarm { workspace_id, .. } => workspace_id,
                    _ => anyhow::bail!("invalid Hub Swarm target"),
                }
            ],
        )?;
        tx.execute(
            "UPDATE schedules SET last_status=?2 WHERE last_run=?1",
            params![key, status],
        )?;
        let pending = tx.execute("DELETE FROM hub_swarm_reports WHERE invocation=?1", [&key])?;
        if let Some(local) = receipt
            && pending == 1
        {
            let Target::Swarm { workspace_id, .. } = &request.target else {
                unreachable!();
            };
            hub_workflow_outcomes::track(
                &tx,
                hub_workflow_outcomes::Admission {
                    invocation: &key,
                    origin: &request.origin,
                    worker: request.worker,
                    run: request.run,
                    workspace: workspace_id,
                },
                now,
            )?;
            hub_workflow_outcomes::accepted(&tx, &key, local, now)?;
        }
        tx.commit()?;
        Ok(())
    }
}
