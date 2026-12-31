//! Scoped schedule changes, serialized with manual and recurring dispatch.
use super::*;
use sha2::{Digest, Sha256};

/// The daemon resolves and authorizes the requested spec before handing it to
/// the store. The original spec prevents authorizing one target and editing another.
pub struct NewAgentEdit {
    pub original: Spec,
    pub spec: Spec,
    pub max_runs: Option<Option<u32>>,
    pub expires_after: Option<Option<i64>>,
    pub request: Value,
}

fn check_new_agent(schedule: &Schedule, expected: &Spec) -> Result<()> {
    ensure!(
        matches!(
            schedule.spec.target,
            Target::Workspace { .. } | Target::WorkspaceAgent { .. }
        ),
        "unknown schedule ID"
    );
    ensure!(
        schedule.spec == *expected,
        "schedule changed during authorization; retry"
    );
    Ok(())
}

fn validate_edit_key(key: &str) -> Result<()> {
    ensure!(
        !key.is_empty() && key.len() <= 512,
        "invalid schedule edit key"
    );
    Ok(())
}

fn is_edit_replay(db: &Connection, key: &str, digest: &[u8]) -> Result<bool> {
    let previous: Option<Vec<u8>> = db
        .query_row(
            "SELECT digest FROM schedule_edit_receipts WHERE request_key=?1",
            [key],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(previous) = previous {
        ensure!(
            previous == digest,
            "schedule edit key already used for different input"
        );
        return Ok(true);
    }
    Ok(false)
}

impl Store {
    pub fn edit_new_agent(
        &mut self,
        id: &str,
        patch: NewAgentEdit,
        now: i64,
        key: &str,
    ) -> Result<Schedule> {
        validate_edit_key(key)?;
        let digest = Sha256::digest(serde_json::to_vec(&(id, &patch.request))?).to_vec();
        let _dispatch = self.lock("dispatch.lock")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let schedule = get(&tx, id)?;
        check_new_agent(&schedule, &patch.original)?;

        if is_edit_replay(&tx, key, &digest)? {
            return Ok(schedule);
        }

        ensure!(
            matches!(
                patch.spec.target,
                Target::Workspace { .. } | Target::WorkspaceAgent { .. }
            ),
            "schedule target must start a new agent"
        );
        patch.spec.validate()?;
        let max_runs = patch.max_runs.unwrap_or(schedule.max_runs);
        ensure!(
            max_runs.is_none_or(|n| (1..=1_000_000).contains(&n)),
            "invalid run limit"
        );
        let expires_at = match patch.expires_after {
            Some(Some(expires_after)) => {
                CreationLimits::Relative {
                    max_runs,
                    expires_after,
                }
                .resolve(now)?
                .expires_at
            }
            Some(None) => None,
            None => schedule.expires_at,
        };
        // Lifting a limit on a completed schedule never re-enables dispatch.
        let enabled = schedule.enabled
            && !schedule.completed(now)
            && max_runs.is_none_or(|n| schedule.run_count < n);
        let changed_cadence = (patch.spec.trigger != schedule.spec.trigger)
            .then(|| patch.spec.trigger.next(now))
            .transpose()?;
        let next_at = enabled
            .then(|| changed_cadence.or(schedule.next_at))
            .flatten();
        tx.execute(
            "UPDATE schedules SET spec=?1,enabled=?2,next_at=?3,updated_at=?4,max_runs=?5,expires_at=?6 WHERE id=?7",
            params![
                serde_json::to_string(&patch.spec)?,
                enabled,
                next_at,
                now,
                max_runs,
                expires_at,
                id
            ],
        )?;
        tx.execute(
            "INSERT INTO schedule_edit_receipts VALUES (?1,?2)",
            params![key, digest],
        )?;
        let schedule = get(&tx, id)?;
        tx.commit()?;
        Ok(schedule)
    }

    /// Update an agent's existing heartbeat without starting or reactivating it.
    pub fn edit_heartbeat_cadence(
        &mut self,
        id: &str,
        caller: &str,
        trigger: Trigger,
        now: i64,
        request_key: &str,
        expected_prompt: &str,
    ) -> Result<Schedule> {
        validate_edit_key(request_key)?;
        // Hash the requested cadence before inheriting a stored timezone.
        let digest = Sha256::digest(serde_json::to_vec(&(
            "heartbeat-cadence",
            id,
            caller,
            &trigger,
            expected_prompt,
        ))?);
        let _dispatch = self.lock("dispatch.lock")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut schedule = get(&tx, id).context("unknown heartbeat ID")?;
        ensure!(
            matches!(&schedule.spec.target, Target::Agent { id } if id == caller),
            "unknown heartbeat ID"
        );
        ensure!(
            schedule.spec.prompt == expected_prompt,
            "heartbeat prompt changed during authorization; retry"
        );
        if is_edit_replay(&tx, request_key, &digest)? {
            return Ok(schedule);
        }

        ensure!(
            matches!(trigger, Trigger::Cron { .. } | Trigger::ZonedCron { .. }),
            "heartbeats require a cron cadence"
        );
        let trigger = match (trigger, &schedule.spec.trigger) {
            (Trigger::Cron { expression }, Trigger::ZonedCron { timezone, .. }) => {
                Trigger::ZonedCron {
                    expression,
                    timezone: timezone.clone(),
                }
            }
            (trigger, _) => trigger,
        };
        let next = trigger.next(now)?;
        let enabled = schedule.enabled && !schedule.completed(now);
        let next_at = if !enabled {
            None
        } else if trigger == schedule.spec.trigger {
            schedule.next_at
        } else {
            Some(next)
        };
        schedule.spec.trigger = trigger;
        tx.execute(
            "UPDATE schedules SET spec=?1,enabled=?2,next_at=?3,updated_at=?4 WHERE id=?5",
            params![
                serde_json::to_string(&schedule.spec)?,
                enabled,
                next_at,
                now,
                id
            ],
        )?;
        tx.execute(
            "INSERT INTO schedule_edit_receipts VALUES (?1,?2)",
            params![request_key, digest.as_slice()],
        )?;
        let schedule = get(&tx, id)?;
        tx.commit()?;
        Ok(schedule)
    }

    /// The GUI has confirmed removing this exact timer, including an active one.
    pub fn remove_workflow(&mut self, id: &str, original: &Spec) -> Result<()> {
        let _dispatch = self.lock("dispatch.lock")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            matches!(
                original.target,
                Target::Swarm { .. } | Target::Experiment { .. }
            ) && &get(&tx, id)?.spec == original,
            "the workflow schedule changed; refresh before removing it"
        );
        tx.execute("DELETE FROM schedules WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn remove_new_agent(&mut self, id: &str, original: &Spec) -> Result<()> {
        let _dispatch = self.lock("dispatch.lock")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        check_new_agent(&get(&tx, id)?, original)?;
        tx.execute("DELETE FROM schedules WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(())
    }
}
