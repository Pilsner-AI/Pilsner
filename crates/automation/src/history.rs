//! Receipts are reserved under the dispatch lock before calling a host.
use super::*;
use sha2::{Digest, Sha256};

const MAX_RFC3339_TIMESTAMP: i64 = 253_402_300_799; // 9999-12-31T23:59:59Z

#[derive(Clone, Copy, Default, Debug, Serialize)]
pub struct Limits {
    pub max_runs: Option<u32>,
    pub expires_at: Option<i64>,
}
impl Limits {
    pub(super) fn validate(&self, now: i64) -> Result<()> {
        ensure!(
            self.max_runs.is_none_or(|n| (1..=1_000_000).contains(&n)),
            "invalid run limit"
        );
        ensure!(
            self.expires_at.is_none_or(|end| end > now),
            "schedule already expired"
        );
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) enum CreationLimits {
    Absolute(Limits),
    Relative {
        max_runs: Option<u32>,
        expires_after: i64,
    },
}

impl CreationLimits {
    pub(super) fn resolve(self, now: i64) -> Result<Limits> {
        match self {
            Self::Absolute(limits) => Ok(limits),
            Self::Relative {
                max_runs,
                expires_after,
            } => {
                let expires_at = now
                    .checked_add(expires_after)
                    .filter(|end| *end <= MAX_RFC3339_TIMESTAMP)
                    .context("expiry duration too large")?;
                ensure!(expires_after > 0, "expiry must be positive");
                Ok(Limits {
                    max_runs,
                    expires_at: Some(expires_at),
                })
            }
        }
    }
}

impl Schedule {
    pub fn completed(&self, now: i64) -> bool {
        self.expires_at.is_some_and(|end| end <= now)
            || self.max_runs.is_some_and(|n| self.run_count >= n)
    }
}

pub struct Invocation {
    pub schedule: Schedule,
    pub key: String,
    pub(super) dispatch_token: Option<String>,
    pub(super) _lock: ScheduleLock,
}

impl Invocation {
    /// The private token must only be sent on the local dispatch path.
    pub fn dispatch_token(&self) -> Option<&str> {
        self.dispatch_token.as_deref()
    }
}

/// A replay can reconcile an existing host receipt, but cannot start another run.
pub struct HubExperimentInvocation {
    pub invocation: Invocation,
    pub replay: bool,
    pub accepted: bool,
}

pub(super) fn token_hash(token: &str) -> String {
    base16ct::lower::encode_string(&Sha256::digest(token))
}

fn dispatch_key(id: &str, token: &str) -> String {
    format!("automation-{id}-{}", token_hash(token))
}

pub(super) fn swarm_run_id(id: &str) -> bool {
    id.strip_prefix("swarmrun_")
        .is_some_and(|suffix| lower_hex(suffix, 32))
}

pub fn scheduled_experiment_run_id(key: &str) -> String {
    format!(
        "exprun_schedule_{}",
        base16ct::lower::encode_string(&Sha256::digest(key))
    )
}

/// The host receipt identity must be the same across lease rotation and process recovery.
pub fn hub_experiment_key(
    hub_origin: &str,
    worker: Uuid,
    run: Uuid,
    id: &str,
    expected: &Target,
) -> Result<String> {
    Ok(format!(
        "hub-experiment-{}",
        base16ct::lower::encode_string(&Sha256::digest(serde_json::to_vec(&(
            hub_origin, worker, run, id, expected
        ))?))
    ))
}

pub(super) fn dispatch_identity(schedule: &Schedule) -> (String, Option<String>) {
    if matches!(
        &schedule.spec.target,
        Target::Agent { .. } | Target::Experiment { .. } | Target::Swarm { .. }
    ) {
        let token = Uuid::new_v4().simple().to_string();
        (dispatch_key(&schedule.id, &token), Some(token))
    } else {
        (
            format!("automation-{}-{}", schedule.id, Uuid::new_v4().simple()),
            None,
        )
    }
}

#[derive(Debug)]
pub struct Run {
    pub key: String,
    pub scheduled_for: i64,
    pub started: i64,
    pub ended: Option<i64>,
    pub status: String,
    pub agent_id: Option<String>,
    pub workspace_id: Option<String>,
    pub experiment_run_id: Option<String>,
    pub swarm_run_id: Option<String>,
}

pub(super) fn creation(
    tx: &Connection,
    key: &str,
    id: &str,
    spec: &Spec,
    enabled: bool,
    limits: CreationLimits,
    heartbeat: bool,
) -> Result<Option<String>> {
    ensure!(!key.is_empty() && key.len() <= 512, "invalid creation key");
    let input = match limits {
        // Preserve digests for creation receipts already stored by the host.
        CreationLimits::Absolute(limits) => serde_json::to_vec(&(spec, enabled, limits))?,
        CreationLimits::Relative {
            max_runs,
            expires_after,
        } => serde_json::to_vec(&("relative-expiry", spec, enabled, max_runs, expires_after))?,
    };
    let mut digest = Sha256::new();
    if heartbeat {
        digest.update(b"heartbeat\0");
    }
    digest.update(input);
    let digest = digest.finalize().to_vec();
    let existing: Option<(Vec<u8>, String)> = tx
        .query_row(
            "SELECT digest,schedule_id FROM schedule_receipts WHERE request_key=?1",
            [key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((saved, resource)) = existing {
        ensure!(
            digest == saved,
            "schedule creation key already used for different input"
        );
        return Ok(Some(resource));
    }
    tx.execute(
        "INSERT INTO schedule_receipts VALUES (?1,?2,?3)",
        params![key, digest, id],
    )?;
    Ok(None)
}

impl Store {
    /// Verify a live scheduler reservation without taking the scheduler's dispatch lock.
    /// The public invocation key is a digest of the random token, never the token itself.
    pub fn heartbeat_dispatch(
        home: &Path,
        key: &str,
        token: &str,
        params: &Value,
    ) -> Result<String> {
        Self::verify_dispatch(home, key, token, params, "agent.send").map(|(name, _)| name)
    }

    pub fn experiment_dispatch(
        home: &Path,
        key: &str,
        token: &str,
        params: &Value,
    ) -> Result<Option<i64>> {
        Self::verify_dispatch(home, key, token, params, "experiment.schedule.dispatch")
            .map(|(_, expires)| expires)
    }

    fn verify_dispatch(
        home: &Path,
        key: &str,
        token: &str,
        params: &Value,
        action: &str,
    ) -> Result<(String, Option<i64>)> {
        ensure!(
            token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid scheduler dispatch"
        );
        let db = Connection::open_with_flags(
            home.join("automation/schedules.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_millis(250))?;
        let (id, name, expires) = dispatch_scope(&db, key, params, action)?;
        ensure!(
            key == dispatch_key(&id, token),
            "invalid scheduler dispatch"
        );
        ensure!(
            action != "experiment.schedule.dispatch"
                || expires.is_none_or(|end| end > Utc::now().timestamp()),
            "experiment schedule has expired"
        );
        Ok((name, expires))
    }

    /// Consume the private token for an exact, live Swarm reservation once.
    pub fn swarm_dispatch(
        home: &Path,
        key: &str,
        token: &str,
        params: &Value,
    ) -> Result<Option<i64>> {
        ensure!(lower_hex(token, 32), "invalid scheduler dispatch");
        let mut db = Connection::open_with_flags(
            home.join("automation/schedules.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_millis(250))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (_, _, expires) = dispatch_scope(&tx, key, params, SWARM_DISPATCH)?;
        ensure!(
            expires.is_some_and(|end| end > Utc::now().timestamp()),
            "swarm schedule has expired"
        );
        ensure!(
            tx.execute(
                "UPDATE schedule_runs SET swarm_dispatch_token_hash=NULL
                 WHERE invocation=?1 AND status='started' AND swarm_dispatch_token_hash=?2",
                (key, token_hash(token)),
            )? == 1,
            "invalid scheduler dispatch"
        );
        tx.commit()?;
        Ok(expires)
    }

    pub fn runs(&self, id: &str) -> Result<Vec<Run>> {
        self.get(id)?;
        let mut stmt=self.db.prepare("SELECT invocation,scheduled_for,started,ended,status,agent_id,workspace_id,experiment_run_id,swarm_run_id FROM schedule_runs WHERE schedule_id=?1 ORDER BY started DESC,rowid DESC LIMIT 100")?;
        Ok(stmt
            .query_map([id], |r| {
                Ok(Run {
                    key: r.get(0)?,
                    scheduled_for: r.get(1)?,
                    started: r.get(2)?,
                    ended: r.get(3)?,
                    status: r.get(4)?,
                    agent_id: r.get(5)?,
                    workspace_id: r.get(6)?,
                    experiment_run_id: r.get(7)?,
                    swarm_run_id: r.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn begin_hub_experiment(
        &mut self,
        id: &str,
        expected: &Target,
        hub_origin: &str,
        worker: Uuid,
        run: Uuid,
        now: i64,
    ) -> Result<HubExperimentInvocation> {
        let lock = self.lock("dispatch.lock")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        mark_uncertain(&tx)?;
        let schedule = get(&tx, id)?;
        ensure!(
            matches!(&schedule.spec.target, Target::Experiment { .. })
                && &schedule.spec.target == expected,
            "Hub experiment schedule target changed"
        );
        // Scope by origin, worker, immutable Hub run, schedule and exact target.
        // Lease tokens rotate when the original worker claims a retry.
        let key = hub_experiment_key(hub_origin, worker, run, id, expected)?;
        let prior: Option<(String, Option<String>)> = tx.query_row(
            "SELECT status,experiment_run_id FROM schedule_runs WHERE invocation=?1 AND schedule_id=?2",
            params![key,id], |row| Ok((row.get(0)?,row.get(1)?)),
        ).optional()?;
        let accepted = if let Some((status, receipt)) = &prior {
            match status.as_str() {
                "accepted" => {
                    ensure!(
                        receipt.as_deref() == Some(scheduled_experiment_run_id(&key).as_str()),
                        "invalid Hub experiment receipt"
                    );
                    true
                }
                "unknown" => {
                    // Hold the dispatch lock while checking for a matching host receipt.
                    tx.execute(
                        "UPDATE schedule_runs SET status='started' WHERE invocation=?1",
                        [&key],
                    )?;
                    false
                }
                _ => anyhow::bail!("invalid Hub experiment dispatch state"),
            }
        } else {
            ensure!(schedule.enabled, "Hub experiment schedule is paused");
            reserve(&tx, &schedule, now, now, &key, Reservation::Hub)?;
            false
        };
        if !accepted {
            let Target::Experiment { workspace_id, .. } = expected else {
                unreachable!();
            };
            hub_workflow_outcomes::track(
                &tx,
                hub_workflow_outcomes::Admission {
                    invocation: &key,
                    origin: hub_origin,
                    worker,
                    run,
                    workspace: workspace_id,
                },
                now,
            )?;
        }
        tx.commit()?;
        Ok(HubExperimentInvocation {
            invocation: Invocation {
                schedule,
                key,
                dispatch_token: None,
                _lock: lock,
            },
            replay: prior.is_some(),
            accepted,
        })
    }

    pub fn begin_manual(
        &mut self,
        id: &str,
        request_key: Option<&str>,
        now: i64,
    ) -> Result<Option<Invocation>> {
        let lock = self.lock("dispatch.lock")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        mark_uncertain(&tx)?;
        let schedule = get(&tx, id)?;
        let specific = if let Some(token) = request_key {
            ensure!(
                !token.is_empty() && token.len() <= 512,
                "invalid dispatch key"
            );
            let key = format!(
                "automation-{}",
                base16ct::lower::encode_string(&Sha256::digest(serde_json::to_vec(&(id, token))?))
            );
            let prior: Option<(String, Option<String>, Option<String>)> = tx.query_row(
                "SELECT status,experiment_run_id,swarm_run_id FROM schedule_runs WHERE invocation=?1 AND schedule_id=?2",
                params![key,id], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
            ).optional()?;
            if let Some((status, experiment_run, swarm_run)) = prior {
                tx.commit()?;
                match &schedule.spec.target {
                    Target::Experiment { .. } => ensure!(
                        status == "accepted"
                            && experiment_run.as_deref()
                                == Some(scheduled_experiment_run_id(&key).as_str()),
                        "experiment dispatch outcome was not confirmed; invocation was not retried"
                    ),
                    Target::Swarm { .. } => ensure!(
                        status == "accepted" && swarm_run.as_deref().is_some_and(swarm_run_id),
                        "swarm dispatch outcome was not confirmed; invocation was not retried"
                    ),
                    _ => (),
                }
                return Ok(None);
            }
            Some(key)
        } else {
            None
        };
        let (key, dispatch_token) = specific
            .map(|key| {
                let token = matches!(&schedule.spec.target, Target::Swarm { .. })
                    .then(|| Uuid::new_v4().simple().to_string());
                (key, token)
            })
            .unwrap_or_else(|| dispatch_identity(&schedule));
        reserve(
            &tx,
            &schedule,
            now,
            now,
            &key,
            Reservation::Local(dispatch_token.as_deref()),
        )?;
        tx.commit()?;
        Ok(Some(Invocation {
            schedule,
            key,
            dispatch_token,
            _lock: lock,
        }))
    }

    pub fn finish(
        &mut self,
        invocation: Invocation,
        outcome: Option<&Value>,
        now: i64,
    ) -> Result<()> {
        self.complete_dispatch(&invocation.schedule, &invocation.key, outcome, now)
    }
    pub(super) fn complete_dispatch(
        &mut self,
        schedule: &Schedule,
        key: &str,
        outcome: Option<&Value>,
        now: i64,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (agent, workspace) = match &schedule.spec.target {
            Target::Experiment { workspace_id, .. } | Target::Swarm { workspace_id, .. } => {
                (None, Some(workspace_id.as_str()))
            }
            Target::Agent { id } => (Some(id.as_str()), None),
            Target::WorkspaceAgent {
                archive_on_finish: Some(_),
                ..
            } => (
                outcome.and_then(|v| v["id"].as_str()),
                outcome.and_then(|v| v["workspaceId"].as_str()),
            ),
            Target::Workspace { id, .. } | Target::WorkspaceAgent { id, .. } => {
                (outcome.and_then(|v| v["id"].as_str()), Some(id.as_str()))
            }
        };
        let experiment_run = if matches!(&schedule.spec.target, Target::Experiment { .. }) {
            outcome
                .map(|v| {
                    v["experimentRunId"]
                        .as_str()
                        .filter(|id| *id == scheduled_experiment_run_id(key))
                        .context("invalid experiment schedule receipt")
                })
                .transpose()?
        } else {
            None
        };
        let swarm = matches!(&schedule.spec.target, Target::Swarm { .. });
        let swarm_run = if swarm && let Some(value) = outcome {
            let consumed: bool = tx.query_row(
                "SELECT swarm_dispatch_token_hash IS NULL FROM schedule_runs
                 WHERE invocation=?1 AND schedule_id=?2 AND status='started'",
                params![key, schedule.id],
                |row| row.get(0),
            )?;
            value
                .as_object()
                .filter(|receipt| consumed && receipt.len() == 1)
                .and_then(|receipt| receipt.get("swarmRunId"))
                .and_then(Value::as_str)
                .filter(|id| swarm_run_id(id))
        } else {
            None
        };
        let invalid_swarm_receipt = swarm && outcome.is_some() && swarm_run.is_none();
        let status = if outcome.is_some() && !invalid_swarm_receipt {
            "accepted"
        } else {
            "unknown"
        };
        ensure!(
            tx.execute(
                "UPDATE schedule_runs SET ended=?1,status=?2,agent_id=?3,workspace_id=?4,
                    experiment_run_id=?7,swarm_run_id=?8,swarm_dispatch_token_hash=NULL
                 WHERE invocation=?5 AND schedule_id=?6 AND status='started'",
                params![
                    now,
                    status,
                    agent,
                    workspace,
                    key,
                    schedule.id,
                    experiment_run,
                    swarm_run
                ],
            )? == 1,
            "run already closed or missing"
        );
        tx.execute(
            "UPDATE schedules SET last_status=?1 WHERE id=?2 AND last_run=?3",
            params![status, schedule.id, key],
        )?;
        if let Some(local) = experiment_run {
            hub_workflow_outcomes::accepted(&tx, key, local, now)?;
        }
        tx.commit()?;
        ensure!(
            !invalid_swarm_receipt,
            "invalid swarm schedule receipt; invocation {key} was not retried"
        );
        Ok(())
    }
}

fn dispatch_scope(
    db: &Connection,
    key: &str,
    params: &Value,
    action: &str,
) -> Result<(String, String, Option<i64>)> {
    let (id, spec, expires): (String, String, Option<i64>) = db.query_row(
        "SELECT schedules.id,spec,expires_at FROM schedule_runs JOIN schedules ON schedules.id=schedule_id
         WHERE invocation=?1 AND status='started'",
        [key],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional()?.context("invalid scheduler dispatch")?;
    let spec: Spec = serde_json::from_str(&spec)?;
    let (method, expected) = spec.request();
    ensure!(
        method == action && *params == expected,
        "invalid scheduler dispatch"
    );
    Ok((id, spec.name, expires))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn experiment() -> Spec {
        Spec {
            name: "Scheduled bytes".into(),
            target: Target::Experiment {
                experiment_id: "experiment".into(),
                workspace_id: "workspace".into(),
                target_host_id: "host".into(),
            },
            trigger: Trigger::Heartbeat { seconds: 60 },
            prompt: String::new(),
        }
    }

    #[test]
    fn experiment_dispatch_requires_exact_live_reservation_and_receipt() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut store = Store::open(home.path())?;
        let (job, _) = store.create(
            experiment(),
            true,
            100,
            Limits {
                max_runs: Some(2),
                expires_at: None,
            },
            None,
        )?;
        let run = store.begin_manual(&job.id, None, 110)?.unwrap();
        let key = run.key.clone();
        let token = run.dispatch_token.clone().unwrap();
        let (_, request) = job.spec.request();
        Store::experiment_dispatch(home.path(), &key, &token, &request)?;
        for field in ["experimentId", "workspaceId", "targetHostId"] {
            let mut altered = request.clone();
            altered[field] = json!("another");
            assert!(Store::experiment_dispatch(home.path(), &key, &token, &altered).is_err());
        }
        assert!(Store::experiment_dispatch(home.path(), &key, &"0".repeat(32), &request).is_err());
        assert!(
            store
                .complete_dispatch(
                    &job,
                    &key,
                    Some(&json!({"experimentRunId":"exprun_schedule_wrong"})),
                    111
                )
                .is_err()
        );
        let exact = scheduled_experiment_run_id(&key);
        store.finish(run, Some(&json!({"experimentRunId":exact})), 111)?;
        assert_eq!(
            store.runs(&job.id)?[0].experiment_run_id.as_deref(),
            Some(exact.as_str())
        );
        assert!(Store::experiment_dispatch(home.path(), &key, &token, &request).is_err());
        Ok(())
    }

    #[test]
    fn experiment_expiry_refuses_a_still_open_dispatch_and_prevents_edit() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut store = Store::open(home.path())?;
        let now = Utc::now().timestamp();
        let (job, _) = store.create(
            experiment(),
            true,
            now - 120,
            Limits {
                max_runs: Some(1),
                expires_at: Some(now - 1),
            },
            None,
        )?;
        let run = store.begin_manual(&job.id, None, now - 60)?.unwrap();
        let (_, request) = job.spec.request();
        let error = Store::experiment_dispatch(
            home.path(),
            &run.key,
            run.dispatch_token.as_ref().unwrap(),
            &request,
        )
        .unwrap_err();
        assert!(error.to_string().contains("expired"));
        store.finish(run, None, now)?;
        assert!(!store.get(&job.id)?.enabled);
        assert!(
            store
                .edit(&job.id, Some("New name".into()), None, None, now)
                .is_err()
        );
        assert_eq!(store.get(&job.id)?.spec, job.spec);
        Ok(())
    }

    #[test]
    fn replay_with_unconfirmed_experiment_receipt_is_not_success_or_another_invocation()
    -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut store = Store::open(home.path())?;
        let (job, _) = store.create(
            experiment(),
            true,
            100,
            Limits {
                max_runs: Some(2),
                expires_at: None,
            },
            None,
        )?;
        drop(
            store
                .begin_manual(&job.id, Some("connection-lost"), 110)?
                .unwrap(),
        );
        drop(store);
        let mut store = Store::open(home.path())?;
        let result = store.begin_manual(&job.id, Some("connection-lost"), 111);
        assert!(matches!(result, Err(error) if error.to_string().contains("not confirmed")));
        let history = store.runs(&job.id)?;
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].status, "unknown");
        assert_eq!(store.get(&job.id)?.run_count, 1);
        let invocation = store
            .begin_manual(&job.id, Some("confirmed"), 112)?
            .unwrap();
        let run_id = scheduled_experiment_run_id(&invocation.key);
        store.finish(invocation, Some(&json!({"experimentRunId":run_id})), 113)?;
        assert!(
            store
                .begin_manual(&job.id, Some("confirmed"), 114)?
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn heartbeat_dispatch_requires_the_private_token_and_exact_reserved_request() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut store = Store::open(home.path())?;
        let job = store.add(
            Spec {
                name: "Check progress".into(),
                target: Target::Agent { id: "agent".into() },
                trigger: Trigger::Heartbeat { seconds: 10 },
                prompt: "Inspect progress".into(),
            },
            true,
            100,
        )?;
        let run = store.begin_manual(&job.id, None, 110)?.unwrap();
        let token = run.dispatch_token.as_deref().unwrap();
        let (_, request) = job.spec.request();
        let verify =
            |key, token, request| Store::heartbeat_dispatch(home.path(), key, token, request);
        assert_eq!(verify(&run.key, token, &request)?, job.spec.name);
        assert!(verify(&run.key, "00000000000000000000000000000000", &request).is_err());
        assert!(verify("automation-fake", token, &request).is_err());
        let mut altered = request.clone();
        altered["prompt"] = json!("Something else");
        assert!(verify(&run.key, token, &altered).is_err());
        let (key, token) = (run.key.clone(), token.to_owned());
        store.finish(run, Some(&Value::Null), 111)?;
        assert!(Store::heartbeat_dispatch(home.path(), &key, &token, &request).is_err());
        Ok(())
    }

    #[test]
    fn v5_backup_and_upgrade_preserve_prior_schedule_history() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut store = Store::open(home.path())?;
        let job = store.add(
            Spec {
                name: "prior heartbeat".into(),
                target: Target::Agent { id: "agent".into() },
                trigger: Trigger::Heartbeat { seconds: 60 },
                prompt: "synthetic input".into(),
            },
            true,
            100,
        )?;
        let attempt = store.begin_manual(&job.id, Some("prior"), 101)?.unwrap();
        let key = attempt.key.clone();
        store.finish(attempt, Some(&json!({})), 102)?;
        store.db.execute_batch(
            "ALTER TABLE schedule_runs DROP COLUMN experiment_run_id;
             ALTER TABLE schedule_runs DROP COLUMN swarm_run_id;
             ALTER TABLE schedule_runs DROP COLUMN swarm_dispatch_token_hash;
             DROP TABLE hub_workflow_outcomes; DROP TABLE hub_swarm_reports;
             PRAGMA user_version=5;",
        )?;
        drop(store);
        let store = Store::open(home.path())?;
        let records = store.runs(&job.id)?;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].key, key);
        assert_eq!(records[0].status, "accepted");
        assert_eq!(records[0].experiment_run_id, None);
        let backups = home.path().join("automation/backups");
        let files = fs::read_dir(backups)?.collect::<std::io::Result<Vec<_>>>()?;
        assert_eq!(files.len(), 1);
        let old = Connection::open_with_flags(
            files[0].path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let schema: i64 = old.pragma_query_value(None, "user_version", |row| row.get(0))?;
        assert_eq!(schema, 5);
        let prior: String = old.query_row(
            "SELECT status FROM schedule_runs WHERE invocation=?1",
            [&key],
            |row| row.get(0),
        )?;
        assert_eq!(prior, "accepted");
        Ok(())
    }
}
