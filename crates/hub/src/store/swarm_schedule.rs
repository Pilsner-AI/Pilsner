//! Lease and report only the reviewed Swarm schedule of a fixed trigger.
use super::*;
use pilsner_domain::swarm::{HubSwarmBinding, HubSwarmSchedule};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReviewedSwarm {
    pub(crate) revision: i64,
    pub(crate) workspace: String,
    pub(crate) target: HubSwarmSchedule,
}

impl ReviewedSwarm {
    pub(super) fn from_trigger(trigger: &Trigger, revision: i64) -> Option<Self> {
        if !trigger.enabled || !trigger.on.contains_key("manual.run") {
            return None;
        }
        Some(Self {
            revision,
            workspace: trigger.run.target.workspace()?.to_owned(),
            target: trigger.run.swarm_schedule.clone()?,
        })
    }

    fn matches(&self, revision: i64, trigger: &Trigger) -> bool {
        trigger.enabled && self.matches_immutable_target(revision, trigger)
    }

    fn matches_immutable_target(&self, revision: i64, trigger: &Trigger) -> bool {
        revision == self.revision
            && trigger.run.target.workspace() == Some(&self.workspace)
            && trigger.run.swarm_schedule.as_ref() == Some(&self.target)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Claim {
    pub(crate) trigger: String,
    pub(crate) revision: i64,
    pub(crate) workspace: String,
    pub(crate) target: HubSwarmSchedule,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Recovery {
    trigger: String,
    revision: i64,
    workspace: String,
    target: HubSwarmSchedule,
    output: Value,
}

#[derive(Serialize)]
pub(crate) struct RecoveredReport {
    reported: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    job: Option<SwarmJob>,
}

#[derive(Serialize)]
pub(crate) struct SwarmJob {
    run_id: Uuid,
    workspace: String,
    trigger: String,
    revision: i64,
    lease_token: String,
    swarm_schedule: HubSwarmSchedule,
}

pub(super) fn validate_worker(conn: &Connection, org: &str, trigger: &Trigger) -> Result<()> {
    if let Some(target) = &trigger.run.swarm_schedule {
        let workspace = trigger.run.target.workspace().ok_or(Fault::Internal)?;
        let permitted: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM workers w WHERE w.id=?1 AND w.org=?2 AND w.revoked_ms IS NULL
             AND ?3 IN (SELECT value FROM json_each(w.workspaces)))",
            params![target.worker.to_string(), org, workspace],
            |row| row.get(0),
        )?;
        if !permitted {
            return Err(Fault::Invalid(
                "Swarm worker is not granted this workspace".into(),
            ));
        }
    }
    Ok(())
}

pub(super) fn valid_report(report: &Report) -> bool {
    report.agent_id.is_none()
        && !report.session_available
        && report.output.as_ref().and_then(report_status) == Some(report.status.as_str())
}

pub(super) fn admitted_run(output: &Value) -> Option<&str> {
    (report_status(output)? == "succeeded")
        .then(|| output["swarmRunId"].as_str())
        .flatten()
}

fn report_status(output: &Value) -> Option<&'static str> {
    let fields = output.as_object().filter(|fields| fields.len() == 1)?;
    if fields
        .get("swarmRunId")
        .and_then(Value::as_str)
        .and_then(|id| id.strip_prefix("swarmrun_"))
        .is_some_and(|id| {
            id.len() == 32
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    {
        Some("succeeded")
    } else if fields.get("reason").and_then(Value::as_str)
        == Some("Host refused the Swarm schedule")
    {
        Some("interrupted")
    } else {
        None
    }
}

// A normal lease verifier contains only the 32-byte token digest. Recovery
// appends the intended report digest, making the token useless for dispatch.
const DIGEST_BYTES: usize = 32;
const REPORT_VERIFIER_BYTES: usize = DIGEST_BYTES * 2;

pub(super) fn report_lease_matches(verifier: &[u8], token: &str, details: Option<&str>) -> bool {
    if verifier.len() == REPORT_VERIFIER_BYTES {
        let (lease, report) = verifier.split_at(DIGEST_BYTES);
        verify(lease, token) && details.is_some_and(|details| verify(report, details))
    } else {
        verify(verifier, token)
    }
}

impl Store {
    pub(crate) fn validate_swarm_worker(&self, org: &str, trigger: &Trigger) -> Result<()> {
        if trigger.run.swarm_schedule.is_some() {
            let conn = self.lock()?;
            validate_worker(&conn, org, trigger)?;
        }
        Ok(())
    }

    pub(crate) fn dispatch_swarm(
        &self,
        org: &str,
        name: &str,
        delivery: &str,
        review: ReviewedSwarm,
    ) -> Result<Receipt> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let changed =
            || Fault::Conflict("Swarm trigger changed. Refresh and review it again.".into());
        let (revision, trigger) = active_trigger(&tx, org, name)?.ok_or_else(changed)?;
        if !review.matches(revision, &trigger) || !trigger.on.contains_key("manual.run") {
            return Err(changed());
        }
        validate_worker(&tx, org, &trigger)?;
        let event = Event::manual(None, String::new(), Default::default());
        let receipt = admit_swarm_signal(&tx, org, name, delivery, &event, now_ms())?;
        let [run] = receipt.run_ids.as_slice() else {
            return Err(changed());
        };
        let matches: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE id=?1 AND org=?2 AND trigger_name=?3
             AND trigger_revision=?4 AND workspace=?5 AND swarm_schedule=?6 AND worker=?7)",
            params![
                run,
                org,
                name,
                revision,
                review.workspace,
                review.target.schedule_id,
                review.target.worker.to_string()
            ],
            |row| row.get(0),
        )?;
        if !matches {
            return Err(changed());
        }
        tx.commit()?;
        Ok(receipt)
    }

    fn reviewed_swarm_scope(
        conn: &Connection,
        worker: &str,
        auth: &str,
        query: &Claim,
    ) -> Result<String> {
        let review = ReviewedSwarm {
            revision: query.revision,
            workspace: query.workspace.clone(),
            target: query.target.clone(),
        };
        if !model::valid_slug(&query.trigger)
            || !review.target.valid()
            || review.revision <= 0
            || !model::valid_workspace(&review.workspace)
        {
            return Err(Fault::Invalid("invalid Swarm claim".into()));
        }
        let (org, workspaces) = worker_grant(conn, worker, auth)?;
        if review.target.worker.to_string() != worker
            || !serde_json::from_str::<Vec<String>>(&workspaces)?.contains(&review.workspace)
        {
            return Err(Fault::Forbidden);
        }
        let (revision, active) =
            active_trigger(conn, &org, &query.trigger)?.ok_or(Fault::NotFound)?;
        if !review.matches(revision, &active) {
            return Err(Fault::NotFound);
        }
        Ok(org)
    }

    pub(crate) fn review_swarm_schedule(
        &self,
        worker: &str,
        auth: &str,
        query: &Claim,
    ) -> Result<()> {
        let conn = self.lock()?;
        Self::reviewed_swarm_scope(&conn, worker, auth, query)?;
        Ok(())
    }

    pub(crate) fn claim_swarm_schedule(
        &self,
        worker: &str,
        auth: &str,
        query: Claim,
        now: i64,
    ) -> Result<Option<SwarmJob>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let org = Self::reviewed_swarm_scope(&tx, worker, auth, &query)?;
        let Claim {
            trigger,
            revision,
            workspace,
            target,
        } = query;
        let review = ReviewedSwarm {
            revision,
            workspace,
            target,
        };
        expire(&tx, now)?;
        let claim: Option<(String, i64)> = tx
            .query_row(
                "SELECT id,deadline_ms FROM runs WHERE org=?1 AND worker=?2 AND trigger_name=?3
             AND trigger_revision=?4 AND workspace=?5 AND swarm_schedule=?6
             AND deadline_ms>?7 AND (state='queued' OR (state='leased' AND length(lease_verifier)=32 AND lease_until_ms<=?7))
             ORDER BY CASE WHEN state='leased' THEN 0 ELSE 1 END,run_order LIMIT 1",
                params![
                    org,
                    worker,
                    trigger,
                    revision,
                    review.workspace,
                    review.target.schedule_id,
                    now
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let job = if let Some((run, deadline)) = claim {
            let lease_token = token();
            let expires = (now + LEASE_MS).min(deadline);
            if tx.execute(
                "UPDATE runs SET state='leased',lease_verifier=?2,lease_until_ms=?3,
                 attempts=attempts+1,status_changed_ms=?4
                 WHERE id=?1 AND (state='queued' OR (state='leased' AND length(lease_verifier)=32 AND lease_until_ms<=?4))",
                params![run, digest(&lease_token).as_slice(), expires, now],
            )? != 1
            {
                return Err(Fault::Conflict("Swarm run already claimed".into()));
            }
            Some(SwarmJob {
                run_id: Uuid::parse_str(&run).map_err(|_| Fault::Internal)?,
                workspace: review.workspace,
                trigger,
                revision,
                lease_token,
                swarm_schedule: review.target,
            })
        } else {
            None
        };
        tx.execute(
            "UPDATE workers SET last_seen_ms=?2 WHERE id=?1",
            params![worker, now],
        )?;
        tx.commit()?;
        Ok(job)
    }

    pub(crate) fn recover_swarm_schedule_report(
        &self,
        worker: &str,
        auth: &str,
        run: &str,
        request: Recovery,
        now: i64,
    ) -> Result<RecoveredReport> {
        let Recovery {
            trigger,
            revision,
            workspace,
            target,
            output,
        } = request;
        let run_id = Uuid::parse_str(run).map_err(|_| Fault::NotFound)?;
        let review = ReviewedSwarm {
            revision,
            workspace,
            target,
        };
        let status = report_status(&output)
            .ok_or_else(|| Fault::Invalid("Invalid Swarm schedule report".into()))?;
        let details = serde_json::to_string(&output)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let (org, workspaces) = worker_grant(&tx, worker, auth)?;
        if review.target.worker.to_string() != worker
            || !serde_json::from_str::<Vec<String>>(&workspaces)?.contains(&review.workspace)
        {
            return Err(Fault::Forbidden);
        }
        type Prior = (String, i64, i64, Vec<u8>, Option<String>, String);
        let (state, lease_until, deadline, verifier, previous, compiled): Prior = tx.query_row(
            "SELECT r.state,r.lease_until_ms,r.deadline_ms,r.lease_verifier,r.details,v.compiled
             FROM runs r JOIN trigger_revisions v ON v.org=r.org AND v.name=r.trigger_name
               AND v.version=r.trigger_revision
             WHERE r.id=?1 AND r.org=?2 AND r.worker=?3 AND r.trigger_name=?4
               AND r.trigger_revision=?5 AND r.workspace=?6 AND r.swarm_schedule=?7
               AND r.attempts>0 AND r.lease_verifier IS NOT NULL AND r.lease_until_ms IS NOT NULL",
            params![run, org, worker, trigger, revision, review.workspace, review.target.schedule_id],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?)),
        ).optional()?.ok_or(Fault::NotFound)?;
        let saved: Trigger = serde_json::from_str(&compiled)?;
        if !review.matches_immutable_target(revision, &saved) || saved.name != trigger {
            return Err(Fault::NotFound);
        }
        if state != "leased" {
            if state == status && previous.as_deref() == Some(details.as_str()) {
                return Ok(RecoveredReport {
                    reported: true,
                    job: None,
                });
            }
            return Err(Fault::Conflict(
                "Swarm run already has a different terminal outcome".into(),
            ));
        }
        if deadline <= now {
            return Err(Fault::Conflict("Swarm run deadline reached".into()));
        }
        if lease_until > now {
            return Err(Fault::Conflict("Swarm run lease is still active".into()));
        }
        if verifier.len() == REPORT_VERIFIER_BYTES && !verify(&verifier[DIGEST_BYTES..], &details) {
            return Err(Fault::Conflict(
                "Swarm report differs from the pending recovery".into(),
            ));
        }
        let lease_token = token();
        let mut recovery_verifier = digest(&lease_token).to_vec();
        recovery_verifier.extend_from_slice(&digest(&details));
        if tx.execute(
            "UPDATE runs SET lease_verifier=?2,lease_until_ms=?3,attempts=attempts+1,status_changed_ms=?4
             WHERE id=?1 AND state='leased' AND lease_until_ms<=?4 AND deadline_ms>?4",
            params![run, recovery_verifier.as_slice(), (now + LEASE_MS).min(deadline), now],
        )? != 1 {
            return Err(Fault::Conflict("Swarm run lease changed".into()));
        }
        tx.commit()?;
        Ok(RecoveredReport {
            reported: false,
            job: Some(SwarmJob {
                run_id,
                workspace: review.workspace,
                trigger,
                revision,
                lease_token,
                swarm_schedule: review.target,
            }),
        })
    }

    pub(crate) fn swarm_schedule_binding(
        &self,
        worker: &str,
        auth: &str,
        run: &str,
        lease: &str,
        now: i64,
    ) -> Result<HubSwarmBinding> {
        let conn = self.lock()?;
        let (org, workspaces) = worker_grant(&conn, worker, auth)?;
        type Lease = (String, i64, String, String, String, i64, Vec<u8>);
        let (trigger, revision, workspace, schedule, compiled, expires_ms, verifier): Lease =
            conn.query_row(
                "SELECT r.trigger_name,r.trigger_revision,r.workspace,r.swarm_schedule,t.compiled,
                 CASE WHEN r.lease_until_ms<r.deadline_ms THEN r.lease_until_ms ELSE r.deadline_ms END,
                 r.lease_verifier
                 FROM runs r JOIN trigger_revisions t ON t.org=r.org AND t.name=r.trigger_name
                   AND t.version=r.trigger_revision
                 JOIN triggers h ON h.org=t.org AND h.name=t.name AND h.active_revision=t.version
                 WHERE r.id=?1 AND r.worker=?5 AND r.org=?3 AND h.enabled=TRUE
                   AND r.state='leased' AND r.lease_until_ms>?4 AND r.deadline_ms>?4
                   AND length(r.lease_verifier)=32
                   AND r.swarm_schedule IS NOT NULL
                   AND r.workspace IN (SELECT value FROM json_each(?2))",
                params![run, workspaces, org, now, worker],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?,
                          row.get(5)?, row.get(6)?)),
            ).optional()?.ok_or(Fault::NotFound)?;
        if lease.len() != 64 || !verify(&verifier, lease) {
            return Err(Fault::Unauthorized);
        }
        let spec: Trigger = serde_json::from_str(&compiled)?;
        let target = spec.run.swarm_schedule.ok_or(Fault::Internal)?;
        if !target.valid()
            || target.worker.to_string() != worker
            || target.schedule_id != schedule
            || spec.run.target.workspace() != Some(workspace.as_str())
        {
            return Err(Fault::Internal);
        }
        Ok(HubSwarmBinding {
            run_id: Uuid::parse_str(run).map_err(|_| Fault::Internal)?,
            workspace,
            trigger,
            revision,
            target,
            expires_ms,
        })
    }
}

#[cfg(test)]
mod tests;
