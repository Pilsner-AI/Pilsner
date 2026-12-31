//! Reserve and redeem one exact, operator-reviewed Research run.
use super::*;

const SOURCE: &str = "swarm.research_offer";
const TTL_MS: i64 = 600_000;
const MAX_WAITING: i64 = 16;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Offer {
    run_id: Uuid,
    workspace: String,
    trigger: String,
    revision: i64,
    expires_ms: i64,
    target: HubExperimentSchedule,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StoredOffer {
    offer: Offer,
    grant_revision: i64,
}

struct Reservation {
    stored: StoredOffer,
    worker: String,
    state: String,
    attempts: i64,
    deadline: i64,
    agent: String,
}

fn unavailable() -> Fault {
    Fault::Conflict("Research offer is no longer available. Review a new offer.".into())
}

fn reservation(conn: &Connection, org: &str, run: &str) -> Result<Reservation> {
    let (stored, worker, state, attempts, deadline, agent): (
        String,
        String,
        String,
        i64,
        i64,
        String,
    ) = conn
        .query_row(
            "SELECT q.request,r.worker,r.state,r.attempts,r.deadline_ms,r.agent
             FROM runs r JOIN receipts q ON q.id=r.receipt AND q.org=r.org
             WHERE r.id=?1 AND r.org=?2 AND q.source=?3",
            params![run, org, SOURCE],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .optional()?
        .ok_or(Fault::NotFound)?;
    Ok(Reservation {
        stored: serde_json::from_str(&stored)?,
        worker,
        state,
        attempts,
        deadline,
        agent,
    })
}

fn grant(conn: &Connection, org: &str, worker: &str, workspace: &str) -> Result<i64> {
    conn.query_row(
        "SELECT COALESCE(g.revision,0) FROM workers w
         LEFT JOIN worker_grant_revisions g ON g.worker=w.id
         WHERE w.id=?1 AND w.org=?2 AND w.revoked_ms IS NULL
           AND ?3 IN (SELECT value FROM json_each(w.workspaces))",
        params![worker, org, workspace],
        |row| row.get(0),
    )
    .optional()?
    .ok_or_else(unavailable)
}

fn reviewed(
    conn: &Connection,
    org: &str,
    name: &str,
    review: &ReviewedResearch,
) -> Result<Trigger> {
    let (revision, trigger) = active_trigger(conn, org, name)?.ok_or_else(unavailable)?;
    if revision != review.revision
        || trigger.on.len() != 1
        || !trigger.on.contains_key("manual.run")
        || !trigger.matches(&Event::manual(None, String::new(), Default::default()))
        || trigger.run.experiment_schedule.as_ref() != Some(&review.target)
        || trigger.run.target.workspace() != Some(review.workspace.as_str())
    {
        return Err(unavailable());
    }
    Ok(trigger)
}

pub(super) fn expire_waiting(conn: &Connection, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE runs SET state='timed_out',status_changed_ms=?1,details='Research offer expired'
         WHERE state='queued' AND attempts=0 AND EXISTS
          (SELECT 1 FROM receipts q WHERE q.id=runs.receipt AND q.source=?2 AND q.received_ms<=?3)",
        params![now, SOURCE, now.saturating_sub(TTL_MS)],
    )?;
    Ok(())
}

impl Store {
    pub(crate) fn issue_swarm_research_offer(
        &self,
        org: &str,
        name: &str,
        auth: &str,
        delivery: &str,
        review: ReviewedResearch,
        clock: impl FnOnce() -> i64,
    ) -> Result<Offer> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        self.require_scopes(&tx, org, auth, &["dispatch"])?;
        if !model::valid_slug(name)
            || delivery.is_empty()
            || delivery.len() > 200
            || !delivery.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(Fault::Invalid(
                "Invalid Research offer trigger or delivery key.".into(),
            ));
        }
        let route = format!("swarm-offer:{name}");
        if let Some(receipt) = duplicate(&tx, org, SOURCE, &route, delivery)? {
            let [run] = receipt.run_ids.as_slice() else {
                return Err(Fault::Internal);
            };
            let saved = reservation(&tx, org, run)?.stored.offer;
            if saved.revision != review.revision
                || saved.trigger != name
                || saved.workspace != review.workspace
                || saved.target != review.target
            {
                return Err(unavailable());
            }
            // Idempotency identifies the original offer, including after it expires or is spent.
            return Ok(saved);
        }
        let now = clock();
        let trigger = reviewed(&tx, org, name, &review)?;
        let worker = review.target.worker.to_string();
        let grant_revision = grant(&tx, org, &worker, &review.workspace)?;
        expire_waiting(&tx, now)?;
        let waiting: i64 = tx.query_row(
            "SELECT count(*) FROM runs r JOIN receipts q ON q.id=r.receipt
             WHERE r.org=?1 AND r.worker=?2 AND r.state='queued' AND r.deadline_ms>?3 AND q.source=?4",
            params![org, worker, now, SOURCE], |r| r.get(0),
        )?;
        if waiting >= MAX_WAITING {
            return Err(Fault::RateLimit);
        }
        let deadline = now
            .saturating_add(model::runtime_ms(&trigger.run.max_runtime).map_err(Fault::Invalid)?);
        let offer = Offer {
            run_id: Uuid::new_v4(),
            workspace: review.workspace,
            trigger: name.to_owned(),
            revision: review.revision,
            expires_ms: now.saturating_add(TTL_MS).min(deadline),
            target: review.target,
        };
        let stored = StoredOffer {
            offer: offer.clone(),
            grant_revision,
        };
        let receipt = id();
        tx.execute(
            "INSERT INTO receipts(id,org,source,route,delivery_key,received_ms,request) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![receipt, org, SOURCE, route, delivery, now, serde_json::to_string(&stored)?],
        )?;
        let agent = trigger.run.agent.static_agent().ok_or(Fault::Internal)?;
        let run = offer.run_id.to_string();
        tx.execute(
            "INSERT INTO runs(id,org,receipt,trigger_name,trigger_revision,workspace,agent,prompt,state,
                created_ms,deadline_ms,status_changed_ms,continue_session,run_order,worker,experiment_schedule)
             VALUES(?1,?2,?3,?4,?5,?6,?7,'','queued',?8,?9,?8,FALSE,
                 (SELECT COALESCE(MAX(run_order),0)+1 FROM runs),?10,?11)",
            params![run, org, receipt, name, offer.revision, offer.workspace,
                serde_json::to_string(agent)?, now, deadline, worker, offer.target.schedule_id],
        )?;
        audit(&tx, org, "swarm_research_offer", &run, now)?;
        tx.commit()?;
        Ok(offer)
    }

    pub(crate) fn cancel_swarm_research_offer(
        &self,
        org: &str,
        name: &str,
        auth: &str,
        offer: &Offer,
        now: i64,
    ) -> Result<()> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        self.require_scopes(&tx, org, auth, &["dispatch"])?;
        let run = offer.run_id.to_string();
        let saved = reservation(&tx, org, &run)?;
        if offer.trigger != name || saved.stored.offer != *offer {
            return Err(Fault::NotFound);
        }
        if saved.attempts != 0 {
            return Err(unavailable());
        }
        if saved.state == "queued" {
            tx.execute(
                "UPDATE runs SET state='interrupted',status_changed_ms=?2,details='Research offer canceled'
                 WHERE id=?1 AND state='queued' AND attempts=0",
                params![run, now],
            )?;
            audit(&tx, org, "swarm_research_offer_cancel", &run, now)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn claim_swarm_research_offer(
        &self,
        worker: &str,
        auth: &str,
        run: &str,
        offer: &Offer,
        attempt_id: &str,
        clock: impl FnOnce() -> i64,
    ) -> Result<Job> {
        if !attempt_id.strip_prefix("swarmattempt_").is_some_and(|id| {
            id.len() == 32
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }) {
            return Err(Fault::Invalid("Invalid Swarm attempt ID.".into()));
        }
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let (org, _) = worker_grant(&tx, worker, auth)?;
        let saved = reservation(&tx, &org, run)?;
        if saved.worker != worker || offer.run_id.to_string() != run || saved.stored.offer != *offer
        {
            return Err(Fault::NotFound);
        }
        let now = clock();
        if now >= offer.expires_ms
            || now >= saved.deadline
            || saved.state != "queued"
            || saved.attempts != 0
            || grant(&tx, &org, worker, &offer.workspace)? != saved.stored.grant_revision
        {
            return Err(unavailable());
        }
        let trigger = reviewed(
            &tx,
            &org,
            &offer.trigger,
            &ReviewedResearch {
                revision: offer.revision,
                workspace: offer.workspace.clone(),
                target: offer.target.clone(),
            },
        )?;
        let lease_token = token();
        if tx.execute(
            "UPDATE runs SET state='leased',lease_verifier=?2,lease_until_ms=?3,attempts=1,status_changed_ms=?4
             WHERE id=?1 AND state='queued' AND attempts=0",
            params![run, digest(&lease_token).as_slice(), now.saturating_add(LEASE_MS).min(saved.deadline), now],
        )? != 1 {
            return Err(unavailable());
        }
        // Reserving or canceling a transfer does not authorize outbound delivery.
        if let Some(connection) = &trigger.run.notify {
            register_reply(&tx, &org, run, connection, &ReplyTarget::Notification, now)?;
        }
        tx.execute(
            "UPDATE workers SET last_seen_ms=?2 WHERE id=?1",
            params![worker, now],
        )?;
        audit(
            &tx,
            &org,
            "swarm_research_offer_claim",
            &format!("{run}:{attempt_id}"),
            now,
        )?;
        let job = Job {
            run_id: run.to_owned(),
            workspace: offer.workspace.clone(),
            deadline_ms: saved.deadline,
            agent: serde_json::from_str(&saved.agent)?,
            experiment_schedule: Some(offer.target.clone()),
            lease_token,
            attempt: 1,
            agent_id: None,
            prompt: String::new(),
            expected_cwd: None,
            worktree: None,
            idle_timeout_ms: None,
            output_schema: None,
            execution_mcp: None,
            session_mcp: None,
            trigger_mcp: None,
            steering: false,
            attachments: Vec::new(),
        };
        tx.commit()?;
        Ok(job)
    }
}

#[cfg(test)]
mod tests;
