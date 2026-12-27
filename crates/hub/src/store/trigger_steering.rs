use super::*;

impl Store {
    pub(crate) fn steering_finished(
        &self,
        worker: &str,
        auth: &str,
        run: &str,
        lease: &str,
        now: i64,
    ) -> Result<bool> {
        let db = self.lock()?;
        let (org, grants) = worker_grant(&db, worker, auth)?;
        let (verifier, finished) = db
            .query_row(
                "SELECT r.lease_verifier,o.finished FROM runs r
             JOIN trigger_steers s ON s.run_id=r.id JOIN trigger_outputs o ON o.run_id=r.id
             WHERE r.id=?1 AND r.workspace IN (SELECT value FROM json_each(?2))
               AND r.org=?3 AND r.worker=?4 AND r.state IN ('running','leased')
               AND r.lease_until_ms>?5 AND r.deadline_ms>?5",
                params![run, grants, org, worker, now],
                |row| Ok((row.get::<Vec<u8>>(0)?, row.get::<bool>(1)?)),
            )
            .optional()?
            .ok_or(Fault::NotFound)?;
        if lease.len() != 64 || !verify(&verifier, lease) {
            return Err(Fault::Unauthorized);
        }
        Ok(finished)
    }

    pub(crate) fn claim_steering(
        &self,
        worker: &str,
        auth: &str,
        parent: &str,
        lease: &str,
        now: i64,
    ) -> Result<Option<Job>> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let (org, grants) = worker_grant(&tx, worker, auth)?;
        expire(&tx, now)?;
        let Some((verifier, agent, root)) = tx
            .query_row(
                "SELECT r.lease_verifier,r.local_agent_id,o.capability_root
             FROM runs r JOIN trigger_outputs o ON o.run_id=r.id
             WHERE r.id=?1 AND r.org=?3 AND r.worker=?4 AND r.state='running'
               AND r.lease_until_ms>?5 AND r.deadline_ms>?5
               AND r.workspace IN (SELECT value FROM json_each(?2))
               AND (r.conversation_key LIKE 'conversation:%' OR r.conversation_key LIKE 'key:%')
               AND r.local_agent_id IS NOT NULL AND o.capability_root IS NOT NULL
               AND NOT EXISTS (SELECT 1 FROM trigger_steers s WHERE s.run_id=r.id)
               AND NOT EXISTS (SELECT 1 FROM trigger_steers s JOIN runs child ON child.id=s.run_id
                 WHERE s.parent=r.id AND child.state IN ('leased','running'))",
                params![parent, grants, org, worker, now],
                |row| {
                    Ok((
                        row.get::<Vec<u8>>(0)?,
                        row.get::<String>(1)?,
                        row.get::<String>(2)?,
                    ))
                },
            )
            .optional()?
        else {
            tx.commit()?;
            return Ok(None);
        };
        if lease.len() != 64 || !verify(&verifier, lease) {
            return Err(Fault::Unauthorized);
        }
        let candidate = tx.query_row(
            "SELECT r.id,r.workspace,r.agent,r.prompt,
                    CASE WHEN p.deadline_ms<r.deadline_ms THEN p.deadline_ms ELSE r.deadline_ms END
             FROM runs p JOIN runs r ON r.org=p.org AND r.trigger_name=p.trigger_name
               AND r.workspace=p.workspace AND r.agent=p.agent AND r.conversation_key=p.conversation_key
             JOIN trigger_outputs o ON o.run_id=r.id
             LEFT JOIN trigger_implicit_replies child_implicit ON child_implicit.run_id=r.id
             LEFT JOIN trigger_implicit_replies parent_implicit ON parent_implicit.run_id=p.id
             WHERE p.id=?1 AND r.state='queued' AND r.worker IS NULL AND r.run_order>p.run_order
               AND (child_implicit.run_id IS NULL OR parent_implicit.run_id IS NOT NULL)
               AND NOT EXISTS (SELECT 1 FROM execution_attachments a WHERE a.receipt=r.receipt)
               AND NOT EXISTS (SELECT 1 FROM run_idle i WHERE i.run_id=r.id)
               AND NOT EXISTS (SELECT 1 FROM runs q WHERE q.org=r.org AND q.trigger_name=r.trigger_name
                 AND q.workspace=r.workspace AND q.conversation_key=r.conversation_key
                 AND q.run_order>=p.run_order AND q.run_order<r.run_order AND q.state='queued')
             ORDER BY r.run_order LIMIT 1",
            params![parent], |row| Ok((row.get::<String>(0)?, row.get::<String>(1)?,
                row.get::<String>(2)?, row.get::<String>(3)?, row.get::<i64>(4)?)),
        ).optional()?;
        let Some((run_id, workspace, settings, mut prompt, deadline_ms)) = candidate else {
            tx.commit()?;
            return Ok(None);
        };
        let lease_token = token();
        tx.execute(
            "UPDATE runs SET state='leased',worker=?2,lease_verifier=?3,lease_until_ms=?4,
             attempts=1,status_changed_ms=?5,resume_agent_id=?6,local_agent_id=?6,deadline_ms=?7 WHERE id=?1",
            params![run_id,worker,digest(&lease_token).as_slice(),(now+LEASE_MS).min(deadline_ms),now,agent,deadline_ms],
        )?;
        tx.execute(
            "INSERT INTO trigger_steers(run_id,parent) VALUES (?1,?2)",
            params![run_id, parent],
        )?;
        prompt.push_str(&format!("\n\nHub execution ID: {run_id}"));
        let mut job = Job {
            run_id,
            workspace,
            agent: serde_json::from_str(&settings)?,
            agent_id: Some(agent),
            prompt,
            deadline_ms,
            lease_token,
            attempt: 1,
            steering: true,
            idle_timeout_ms: None,
            expected_cwd: None,
            output_schema: None,
            execution_mcp: None,
            session_mcp: None,
            trigger_mcp: None,
            attachments: Vec::new(),
        };
        job.trigger_mcp = trigger_outputs::claim(&tx, &self.bootstrap, &job, Some(&root), true)?;
        tx.commit()?;
        Ok(Some(job))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const BOOT: &str = "synthetic-steering-bootstrap-token";
    const AGENT: &str = "agt_11111111111111111111111111111111";

    fn exercise(open: impl Fn() -> Store) {
        let store = open();
        let org = "trigger-steering";
        store.create_org(org, "Fixture").unwrap();
        store
            .save_trigger(
                org,
                "inbox",
                r#"name: inbox
on: {manual.run: {}}
inputs: {thread: {type: string, required: true}}
run:
  target: {workspace: fixture}
  agent: {provider: fixture}
  prompt: fixture
  continuation: {mode: key, key: '${{ paseo.inputs.thread }}'}
  outputs: {slack.reply: {max: 1}}
"#,
                Some(0),
            )
            .unwrap();
        let owner = store
            .enroll(org, "owner", ["fixture".into()].into())
            .unwrap();
        let peer = store
            .enroll(org, "peer", ["fixture".into()].into())
            .unwrap();
        let time = now_ms();
        let admit = |delivery, thread| {
            store
                .ingest(
                    org,
                    Some("inbox"),
                    delivery,
                    Event::manual(
                        None,
                        String::new(),
                        [("thread".into(), json!(thread))].into(),
                    ),
                )
                .unwrap()
                .run_ids
                .remove(0)
        };
        let first = admit("first", "same");
        let child = admit("child", "same");
        let third = admit("third", "same");
        let other = admit("other", "separate");
        let claim = |db: &Store, worker: &NewCredential, time| {
            db.claim_job(
                &worker.id,
                &worker.token,
                time,
                None,
                ClaimFeatures {
                    trigger_mcp: true,
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let parent = claim(&store, &owner, time).unwrap();
        assert_eq!(parent.run_id, first);
        assert!(!parent.steering);
        let parent_cap = parent.trigger_mcp.as_ref().unwrap();
        let report = |db: &Store, worker: &NewCredential, job: &Job, status: &str, time| {
            db.report(
                &worker.id,
                &job.run_id,
                &worker.token,
                Report {
                    lease_token: job.lease_token.clone(),
                    status: status.into(),
                    output: None,
                    agent_id: Some(AGENT.into()),
                    session_available: status == "succeeded",
                },
                time,
            )
        };
        report(&store, &owner, &parent, "running", time).unwrap();
        let other = claim(&store, &peer, time)
            .filter(|job| job.run_id == other)
            .unwrap();
        assert!(!other.steering);
        assert!(
            store
                .claim_steering(&peer.id, &peer.token, &first, &parent.lease_token, time)
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            store.claim_steering(&owner.id, &owner.token, &first, &other.lease_token, time),
            Err(Fault::Unauthorized)
        ));
        let child_job = store
            .claim_steering(&owner.id, &owner.token, &first, &parent.lease_token, time)
            .unwrap()
            .unwrap();
        assert_eq!(child_job.run_id, child);
        assert_eq!(child_job.deadline_ms, parent.deadline_ms);
        assert_eq!(child_job.agent_id.as_deref(), Some(AGENT));
        assert!(child_job.steering);
        let shared = child_job.trigger_mcp.as_ref().unwrap();
        assert_eq!(
            (shared.path.as_str(), shared.token.as_str()),
            (parent_cap.path.as_str(), parent_cap.token.as_str())
        );
        assert_ne!(child_job.lease_token, parent.lease_token);
        assert!(
            store
                .claim_steering(&owner.id, &owner.token, &first, &parent.lease_token, time)
                .unwrap()
                .is_none()
        );
        assert!(claim(&store, &peer, time).is_none());
        let root = shared.path.split('/').nth(2).unwrap();
        store
            .finish_trigger_execution(root, &shared.token, &child, time)
            .unwrap();
        assert!(matches!(
            report(&store, &owner, &parent, "succeeded", time),
            Err(Fault::Conflict(_))
        ));
        report(&store, &owner, &child_job, "succeeded", time).unwrap();
        let third_job = store
            .claim_steering(&owner.id, &owner.token, &first, &parent.lease_token, time)
            .unwrap()
            .unwrap();
        assert_eq!(third_job.run_id, third);
        report(&store, &owner, &parent, "running", time + 10_000).unwrap();
        let reopened = open();
        assert!(
            claim(&reopened, &peer, time + LEASE_MS).is_some_and(|job| job.run_id == other.run_id)
        );
        let recovered = claim(&reopened, &owner, time + LEASE_MS).unwrap();
        assert_eq!(recovered.run_id, third);
        assert!(recovered.steering && recovered.attempt == 2);
        assert_ne!(recovered.lease_token, third_job.lease_token);
        assert!(matches!(
            report(&reopened, &owner, &third_job, "running", time + LEASE_MS),
            Err(Fault::Conflict(_))
        ));
        assert_eq!(recovered.trigger_mcp.as_ref().unwrap().path, shared.path);
        reopened
            .finish_trigger_execution(root, &shared.token, &first, time + LEASE_MS)
            .unwrap();
        report(&reopened, &owner, &parent, "succeeded", time + LEASE_MS).unwrap();
        reopened
            .finish_trigger_execution(root, &shared.token, &third, time + LEASE_MS)
            .unwrap();
        report(&reopened, &owner, &recovered, "succeeded", time + LEASE_MS).unwrap();
    }

    #[test]
    fn sqlite_steering_uses_distinct_leases_and_recovers() {
        let folder = tempfile::tempdir().unwrap();
        exercise(|| Store::open(&folder.path().join("steering.sqlite"), BOOT).unwrap());
    }

    #[test]
    #[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
    fn postgres_steering_uses_distinct_leases_and_recovers() {
        let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
        exercise(|| Store::open_postgres(&dsn, BOOT).unwrap());
    }
}
