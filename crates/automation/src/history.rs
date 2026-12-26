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
    _lock: ScheduleLock,
}

fn dispatch_key(id: &str, token: &str) -> String {
    format!(
        "automation-{id}-{}",
        base16ct::lower::encode_string(&Sha256::digest(token))
    )
}

pub(super) fn dispatch_identity(schedule: &Schedule) -> (String, Option<String>) {
    if matches!(&schedule.spec.target, Target::Agent { .. }) {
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
        ensure!(
            token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid scheduler dispatch"
        );
        let db = Connection::open_with_flags(
            home.join("automation/schedules.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_millis(250))?;
        let (id, spec): (String, String) = db.query_row(
            "SELECT schedules.id,spec FROM schedule_runs JOIN schedules ON schedules.id=schedule_id
             WHERE invocation=?1 AND status='started'",
            [key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?.context("invalid scheduler dispatch")?;
        let spec: Spec = serde_json::from_str(&spec)?;
        let (method, expected) = spec.request();
        ensure!(
            key == dispatch_key(&id, token) && method == "agent.send" && *params == expected,
            "invalid scheduler dispatch"
        );
        Ok(spec.name)
    }

    pub fn runs(&self, id: &str) -> Result<Vec<Run>> {
        self.get(id)?;
        let mut stmt=self.db.prepare("SELECT invocation,scheduled_for,started,ended,status,agent_id,workspace_id FROM schedule_runs WHERE schedule_id=?1 ORDER BY started DESC,rowid DESC LIMIT 100")?;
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
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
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
            if tx
                .prepare("SELECT 1 FROM schedule_runs WHERE invocation=?1")?
                .exists([&key])?
            {
                tx.commit()?;
                return Ok(None);
            }
            Some(key)
        } else {
            None
        };
        let (key, dispatch_token) = specific
            .map(|key| (key, None))
            .unwrap_or_else(|| dispatch_identity(&schedule));
        reserve(&tx, &schedule, now, now, &key)?;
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
        let status = if outcome.is_some() {
            "accepted"
        } else {
            "unknown"
        };
        let (agent, workspace) = match &schedule.spec.target {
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
        ensure!(tx.execute("UPDATE schedule_runs SET ended=?1,status=?2,agent_id=?3,workspace_id=?4 WHERE invocation=?5 AND schedule_id=?6 AND status='started'",
            params![now,status,agent,workspace,key,schedule.id])?==1,"run already closed or missing");
        tx.execute(
            "UPDATE schedules SET last_status=?1 WHERE id=?2 AND last_run=?3",
            params![status, schedule.id, key],
        )?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
