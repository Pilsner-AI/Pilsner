//! Local persisted schedules executed through the host's authenticated CLI.
mod backup;
mod cadence;
mod edits;
mod heartbeats;
mod history;
mod hub_swarms;
mod hub_workflow_outcomes;
mod schema_legacy;
pub use hub_swarms::{HubSwarmRequest, HubSwarmReservation};
pub use hub_workflow_outcomes::HubWorkflowOutcome;
pub mod imports;
pub mod local_cli;
pub use cadence::interval_cron;
pub use edits::NewAgentEdit;
pub use heartbeats::BackgroundHeartbeat;
pub use history::{
    HubExperimentInvocation, Invocation, Limits, Run, hub_experiment_key,
    scheduled_experiment_run_id,
};

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use croner::Cron;
use history::CreationLimits;
use local_cli::LocalCli;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    str::FromStr,
    time::Duration,
};
use uuid::Uuid;

const SCHEMA_VERSION: i64 = 10;
const SWARM_DISPATCH: &str = "swarm.schedule.dispatch";
const MAX_JOBS: i64 = 1000;
const MISSED_AFTER: i64 = 15;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Trigger {
    Cron {
        expression: String,
    },
    ZonedCron {
        expression: String,
        timezone: String,
    },
    Heartbeat {
        seconds: u32,
    },
}

impl Trigger {
    pub fn next(&self, after: i64) -> Result<i64> {
        match self {
            Self::Cron { expression } | Self::ZonedCron { expression, .. } => {
                let zone = if let Self::ZonedCron { timezone, .. } = self {
                    timezone
                        .parse::<chrono_tz::Tz>()
                        .context("invalid schedule timezone")?
                } else {
                    chrono_tz::UTC
                };
                ensure!(
                    expression.len() <= 128 && expression.split_whitespace().count() == 5,
                    "cron requires five fields (minute, hour, day, month, weekday)"
                );
                let current = DateTime::<Utc>::from_timestamp(after, 0)
                    .context("invalid schedule timestamp")?;
                Ok(Cron::from_str(expression)
                    .context("invalid cron expression")?
                    .find_next_occurrence(&current.with_timezone(&zone), false)
                    .context("cron could not find a future occurrence")?
                    .timestamp())
            }
            Self::Heartbeat { seconds } => {
                ensure!(
                    (1..=2_592_000).contains(seconds),
                    "heartbeat must be 1 through 2592000 seconds"
                );
                after
                    .checked_add(i64::from(*seconds))
                    .context("invalid schedule timestamp")
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    Swarm {
        swarm_id: String,
        workspace_id: String,
        target_host_id: String,
        policy_revision: i64,
        definition_digest: String,
    },
    Experiment {
        experiment_id: String,
        workspace_id: String,
        target_host_id: String,
    },
    Agent {
        id: String,
    },
    Workspace {
        id: String,
        provider: String,
        model: Option<String>,
    },
    WorkspaceAgent {
        id: String,
        provider: String,
        model: Option<String>,
        mode_id: Option<String>,
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        archive_on_finish: Option<bool>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        worktree: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thinking_option_id: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spec {
    pub name: String,
    pub target: Target,
    pub prompt: String,
    pub trigger: Trigger,
}

impl Spec {
    fn validate(&self) -> Result<()> {
        fn nonempty(s: &str, max: usize) -> bool {
            !s.trim().is_empty() && s.len() <= max && !s.contains('\0')
        }
        let name_limit = if matches!(self.target, Target::Swarm { .. }) {
            256
        } else {
            128
        };
        ensure!(
            nonempty(&self.name, name_limit) || self.name.is_empty(),
            "invalid schedule name ({name_limit} byte limit)"
        );
        ensure!(
            if matches!(
                &self.target,
                Target::Experiment { .. } | Target::Swarm { .. }
            ) {
                self.prompt.is_empty()
            } else {
                nonempty(&self.prompt, 32 * 1024)
            },
            "invalid prompt (32 KiB limit)"
        );
        match &self.target {
            Target::Swarm {
                swarm_id,
                workspace_id,
                target_host_id,
                policy_revision,
                definition_digest,
            } => {
                ensure!(
                    [swarm_id, workspace_id, target_host_id]
                        .iter()
                        .all(|id| nonempty(id, 256))
                        && *policy_revision > 0
                        && lower_hex(definition_digest, 64),
                    "invalid swarm schedule target"
                );
                ensure!(
                    !matches!(&self.trigger, Trigger::Heartbeat {seconds} if *seconds < 60),
                    "swarm schedules must be at least one minute apart"
                );
            }
            Target::Experiment {
                experiment_id,
                workspace_id,
                target_host_id,
            } => {
                ensure!(
                    [experiment_id, workspace_id, target_host_id]
                        .iter()
                        .all(|id| nonempty(id, 256)),
                    "invalid experiment schedule target"
                );
                ensure!(
                    !matches!(&self.trigger, Trigger::Heartbeat {seconds} if *seconds < 60),
                    "experiment schedules must be at least one minute apart"
                );
            }
            Target::Agent { id } => ensure!(nonempty(id, 256), "invalid agent ID"),
            Target::Workspace {
                id,
                provider,
                model,
            }
            | Target::WorkspaceAgent {
                id,
                provider,
                model,
                ..
            } => ensure!(
                nonempty(id, 256)
                    && nonempty(provider, 256)
                    && model.as_ref().is_none_or(|s| nonempty(s, 256)),
                "invalid workspace, provider or model"
            ),
        }
        if let Target::WorkspaceAgent {
            mode_id,
            title,
            archive_on_finish,
            worktree,
            thinking_option_id,
            ..
        } = &self.target
        {
            ensure!(
                mode_id.as_deref().is_none_or(|value| nonempty(value, 256))
                    && title.as_deref().is_none_or(|value| nonempty(value, 256)),
                "invalid workspace agent title or mode"
            );
            ensure!(
                thinking_option_id.as_deref().is_none_or(|value| {
                    !value.is_empty()
                        && value.trim() == value
                        && value.len() <= 512
                        && !value.chars().any(char::is_control)
                }),
                "invalid thinking option ID"
            );
            ensure!(
                !worktree || archive_on_finish.is_some(),
                "worktree schedules require an explicit archive-on-finish choice"
            );
        }
        Ok(())
    }

    pub fn request(&self) -> (&'static str, Value) {
        let title = if self.name.is_empty() {
            "Scheduled task"
        } else {
            &self.name
        };
        match &self.target {
            Target::Swarm {
                swarm_id,
                workspace_id,
                target_host_id,
                policy_revision,
                definition_digest,
            } => (
                SWARM_DISPATCH,
                json!({"swarmId":swarm_id,"workspaceId":workspace_id,"targetHostId":target_host_id,
                    "policyRevision":policy_revision,"definitionDigest":definition_digest}),
            ),
            Target::Experiment {
                experiment_id,
                workspace_id,
                target_host_id,
            } => (
                "experiment.schedule.dispatch",
                json!({"experimentId":experiment_id,"workspaceId":workspace_id,"targetHostId":target_host_id}),
            ),
            Target::Agent { id } => ("agent.send", json!({"id":id,"prompt":self.prompt})),
            Target::Workspace {
                id,
                provider,
                model,
            } => (
                "agent.create",
                json!({"workspaceId":id,"provider":provider,"model":model,"prompt":self.prompt,
                    "title":title,"background":true}),
            ),
            Target::WorkspaceAgent {
                id,
                provider,
                model,
                mode_id,
                title: configured_title,
                archive_on_finish,
                worktree,
                thinking_option_id,
            } => {
                let mut args = json!({"workspaceId":id,"provider":provider,"model":model,"modeId":mode_id,
                    "prompt":self.prompt,"title":configured_title.as_deref().unwrap_or(title),"background":true});
                if let Some(thinking_option_id) = thinking_option_id {
                    args["thinkingOptionId"] = json!(thinking_option_id);
                }
                if *worktree {
                    args["scheduleRun"] =
                        json!({"archiveOnFinish":archive_on_finish,"isolation":"worktree"});
                } else if let Some(archive_on_finish) = archive_on_finish {
                    args["scheduleRun"] = json!({"archiveOnFinish":archive_on_finish});
                }
                ("agent.create", args)
            }
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Schedule {
    pub id: String,
    pub spec: Spec,
    pub enabled: bool,
    pub next_at: Option<i64>,
    pub last_run: Option<String>,
    pub last_status: Option<String>,
    pub last_attempt_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub paused_at: Option<i64>,
    pub run_count: u32,
    pub max_runs: Option<u32>,
    pub expires_at: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Receipt {
    pub schedule_id: String,
    pub key: String,
    pub status: &'static str,
    pub result: Option<Value>,
}

pub struct Store {
    db: Connection,
    dir: PathBuf,
}

pub struct ScheduleLock(File);

/// Keeps the schedule store stable while the host removes an agent.
pub struct TargetGuard {
    _connection: Connection,
}

impl Drop for ScheduleLock {
    fn drop(&mut self) {
        // A concurrent fork can briefly hold a copy of the descriptor.
        let _ = self.0.unlock();
    }
}

impl Store {
    pub fn guard_agent_removal(self, id: &str) -> Result<TargetGuard> {
        // Opening an immediate transaction also excludes independent scheduler
        // writers. Dropping the owned connection releases it without changes.
        self.db.execute_batch("BEGIN IMMEDIATE")?;
        let referenced: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM schedules
             WHERE json_extract(spec,'$.target.kind')='agent'
               AND json_extract(spec,'$.target.id')=?1)",
            [id],
            |row| row.get(0),
        )?;
        ensure!(!referenced, "agent is a schedule or heartbeat target");
        Ok(TargetGuard {
            _connection: self.db,
        })
    }

    pub fn open(home: &Path) -> Result<Self> {
        ensure!(
            home.is_dir(),
            "Pilsner home does not exist; select it with --home"
        );
        let dir = home.join("automation");
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&dir) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
        ensure!(
            dir.symlink_metadata()?.is_dir(),
            "automation state must be a real directory"
        );
        let path = dir.join("schedules.db");
        if let Ok(meta) = path.symlink_metadata() {
            ensure!(meta.is_file(), "automation database must be a regular file");
        }
        let mut db = Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::default() | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_secs(5))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(
            (0..=SCHEMA_VERSION).contains(&version),
            "automation database requires a newer version"
        );
        if (1..SCHEMA_VERSION).contains(&version) {
            backup::before_upgrade(&path, &dir, version)
                .context("could not preserve automation ledger before upgrading")?;
        }
        if version == 0 {
            let empty: bool = tx.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*')",
                [],
                |row| row.get(0),
            )?;
            ensure!(empty, "unversioned automation database is not empty");
            tx.execute_batch(include_str!("schema-v10.sql"))?;
        } else if version < SCHEMA_VERSION {
            schema_legacy::upgrade(&tx, version)?;
        }
        ensure!(
            tx.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?
                == SCHEMA_VERSION,
            "incomplete automation schema initialization"
        );
        tx.commit()?;
        Ok(Self { db, dir })
    }

    pub fn add(&mut self, spec: Spec, enabled: bool, now: i64) -> Result<Schedule> {
        Ok(self.create(spec, enabled, now, Limits::default(), None)?.0)
    }
    pub fn create(
        &mut self,
        spec: Spec,
        enabled: bool,
        now: i64,
        limits: Limits,
        request: Option<&str>,
    ) -> Result<(Schedule, bool)> {
        self.create_inner(
            spec,
            enabled,
            now,
            CreationLimits::Absolute(limits),
            request,
            false,
        )
    }

    /// Retrying the same relative-expiry request preserves the original deadline.
    pub fn create_with_relative_expiry(
        &mut self,
        spec: Spec,
        enabled: bool,
        now: i64,
        max_runs: Option<u32>,
        expires_after: i64,
        request: Option<&str>,
    ) -> Result<(Schedule, bool)> {
        self.create_inner(
            spec,
            enabled,
            now,
            CreationLimits::Relative {
                max_runs,
                expires_after,
            },
            request,
            false,
        )
    }

    /// A named heartbeat refreshes the caller's matching incomplete job.
    pub fn create_heartbeat(
        &mut self,
        spec: Spec,
        now: i64,
        max_runs: Option<u32>,
        expires_after: Option<i64>,
        request: &str,
    ) -> Result<Schedule> {
        ensure!(
            matches!(spec.target, Target::Agent { .. })
                && matches!(
                    spec.trigger,
                    Trigger::Cron { .. } | Trigger::ZonedCron { .. }
                ),
            "heartbeats require an existing agent and cron cadence"
        );
        let limits = match expires_after {
            Some(expires_after) => CreationLimits::Relative {
                max_runs,
                expires_after,
            },
            None => CreationLimits::Absolute(Limits {
                max_runs,
                expires_at: None,
            }),
        };
        Ok(self
            .create_inner(spec, true, now, limits, Some(request), true)?
            .0)
    }

    fn create_inner(
        &mut self,
        mut spec: Spec,
        enabled: bool,
        now: i64,
        requested_limits: CreationLimits,
        request: Option<&str>,
        heartbeat: bool,
    ) -> Result<(Schedule, bool)> {
        ensure!(
            !spec.name.is_empty() || matches!(spec.target, Target::Agent { .. }),
            "invalid schedule name (128 byte limit)"
        );
        spec.validate()?;
        if matches!(&spec.target, Target::Experiment { .. }) {
            ensure!(
                requested_limits
                    .resolve(now)?
                    .max_runs
                    .is_some_and(|limit| (1..=32).contains(&limit)),
                "experiment schedules require 1 to 32 invocations"
            );
        }
        if matches!(&spec.target, Target::Swarm { .. }) {
            let limits = requested_limits.resolve(now)?;
            ensure!(
                limits
                    .max_runs
                    .is_some_and(|limit| (1..=32).contains(&limit)),
                "swarm schedules require 1 to 32 invocations"
            );
            ensure!(
                limits.expires_at.is_some(),
                "swarm schedules require a deadline"
            );
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = if heartbeat
            && !spec.name.is_empty()
            && let Target::Agent { id } = &spec.target
        {
            let mut query = tx.prepare(
                "SELECT * FROM schedules
                 WHERE json_extract(spec,'$.target.kind')='agent'
                   AND json_extract(spec,'$.target.id')=?1 AND json_extract(spec,'$.name')=?2
                   AND (expires_at IS NULL OR expires_at>?3)
                   AND (max_runs IS NULL OR run_count<max_runs)
                 ORDER BY created_at,id LIMIT 1",
            )?;
            let mut rows = query.query(params![id, spec.name, now])?;
            rows.next()?.map(decode).transpose()?
        } else {
            None
        };
        let id = existing
            .as_ref()
            .map(|s| s.id.clone())
            .unwrap_or_else(|| format!("sch_{}", Uuid::new_v4().simple()));
        if let Some(key) = request
            && let Some(known) =
                history::creation(&tx, key, &id, &spec, enabled, requested_limits, heartbeat)?
        {
            return Ok((get(&tx, &known)?, false));
        }
        let limits = requested_limits.resolve(now)?;
        limits.validate(now)?;
        if matches!(spec.target, Target::Swarm { .. }) {
            let first = spec.trigger.next(now)?;
            ensure!(
                limits
                    .expires_at
                    .is_some_and(|end| first < end && end <= now.saturating_add(30 * 86400)),
                "Swarm schedules must expire after the first run and within 30 days"
            );
        }
        if let Some(current) = existing {
            if let (Trigger::Cron { expression }, Trigger::ZonedCron { timezone, .. }) =
                (&spec.trigger, current.spec.trigger)
            {
                spec.trigger = Trigger::ZonedCron {
                    expression: expression.clone(),
                    timezone,
                };
            }
            let next = spec.trigger.next(now)?;
            tx.execute(
                "UPDATE schedules SET spec=?1,enabled=1,next_at=?2,updated_at=?3,
                    paused_at=NULL,max_runs=?4,expires_at=?5,
                    heartbeat_generation=heartbeat_generation+1 WHERE id=?6",
                params![
                    serde_json::to_string(&spec)?,
                    next,
                    now,
                    limits.max_runs,
                    limits.expires_at,
                    id
                ],
            )?;
            let schedule = get(&tx, &id)?;
            tx.commit()?;
            return Ok((schedule, false));
        }
        let next = spec.trigger.next(now)?;
        let count: i64 = tx.query_row("SELECT count(*) FROM schedules", [], |r| r.get(0))?;
        ensure!(count < MAX_JOBS, "schedule limit reached");
        tx.execute(
            "INSERT INTO schedules(id,spec,enabled,next_at,created_at,updated_at,paused_at,max_runs,expires_at) VALUES (?1,?2,?3,?4,?5,?5,?6,?7,?8)",
            params![
                id,
                serde_json::to_string(&spec)?,
                enabled,
                enabled.then_some(next),now,(!enabled).then_some(now),limits.max_runs,limits.expires_at
            ],
        )?;
        let schedule = get(&tx, &id)?;
        tx.commit()?;
        Ok((schedule, true))
    }

    pub fn list(&self) -> Result<Vec<Schedule>> {
        let mut query = self.db.prepare("SELECT * FROM schedules ORDER BY id")?;
        let mut rows = query.query([])?;
        let mut schedules = Vec::new();
        while let Some(row) = rows.next()? {
            schedules.push(decode(row)?);
        }
        Ok(schedules)
    }

    pub fn get(&self, id: &str) -> Result<Schedule> {
        get(&self.db, id)
    }

    /// Editing a paused schedule never starts work.
    pub fn edit(
        &mut self,
        id: &str,
        name: Option<String>,
        prompt: Option<String>,
        trigger: Option<Trigger>,
        now: i64,
    ) -> Result<Schedule> {
        ensure!(
            name.is_some() || prompt.is_some() || trigger.is_some(),
            "no schedule changes supplied"
        );
        let _dispatch = self.lock("dispatch.lock")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut schedule = get(&tx, id)?;
        ensure!(
            !matches!(schedule.spec.target, Target::Experiment { .. }),
            "experiment schedules cannot be edited"
        );
        ensure!(
            !matches!(schedule.spec.target, Target::Swarm { .. }),
            "swarm schedules cannot be edited"
        );
        ensure!(!schedule.enabled, "pause the schedule before editing");
        if let Some(name) = name {
            ensure!(
                !name.is_empty() || matches!(schedule.spec.target, Target::Agent { .. }),
                "invalid schedule name (128 byte limit)"
            );
            schedule.spec.name = name;
        }
        if let Some(prompt) = prompt {
            schedule.spec.prompt = prompt;
        }
        if let Some(trigger) = trigger {
            schedule.spec.trigger = trigger;
        }
        schedule.spec.validate()?;
        schedule.spec.trigger.next(now)?;
        tx.execute(
            "UPDATE schedules SET spec=?1,updated_at=?3 WHERE id=?2",
            params![serde_json::to_string(&schedule.spec)?, id, now],
        )?;
        tx.commit()?;
        self.get(id)
    }

    pub fn remove(&mut self, id: &str) -> Result<()> {
        self.remove_scoped(id, None)
    }

    /// Remove a heartbeat without leaving it paused if deletion fails.
    pub fn remove_heartbeat(&mut self, id: &str, caller: &str) -> Result<()> {
        self.remove_scoped(id, Some(caller))
    }

    fn remove_scoped(&mut self, id: &str, caller: Option<&str>) -> Result<()> {
        let _dispatch = self.lock("dispatch.lock")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(caller) = caller {
            let schedule = get(&tx, id).context("unknown heartbeat ID")?;
            ensure!(
                matches!(schedule.spec.target, Target::Agent { id } if id == caller),
                "unknown heartbeat ID"
            );
        } else {
            ensure!(
                !get(&tx, id)?.enabled,
                "pause the schedule before removing it"
            );
        }
        tx.execute("DELETE FROM schedules WHERE id=?1", [id])?;
        // Keep any adoption receipt to prevent recreating removed schedules.
        tx.commit()?;
        Ok(())
    }

    pub fn enable(&mut self, id: &str, enabled: bool, now: i64) -> Result<Schedule> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = get(&tx, id)?;
        ensure!(
            !enabled || !current.completed(now),
            "schedule has completed"
        );
        if current.enabled != enabled {
            let next = if enabled {
                Some(current.spec.trigger.next(now)?)
            } else {
                None
            };
            tx.execute(
                "UPDATE schedules SET enabled=?1,next_at=?2,updated_at=?4,paused_at=?5 WHERE id=?3",
                params![enabled, next, id, now, (!enabled).then_some(now)],
            )?;
        }
        tx.commit()?;
        self.get(id)
    }

    fn lock(&self, filename: &str) -> Result<ScheduleLock> {
        let path = self.dir.join(filename);
        if let Ok(meta) = path.symlink_metadata() {
            ensure!(meta.is_file(), "automation lock must be a regular file");
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        lock.try_lock()
            .with_context(|| format!("Cannot acquire {filename}"))?;
        Ok(ScheduleLock(lock))
    }

    /// Acquire the scheduler singleton and discard missed occurrences without
    /// moving times already in the future.
    pub fn start_service(&mut self, now: i64) -> Result<ScheduleLock> {
        let lease = self.lock("service.lock")?;
        let _dispatch = self.lock("dispatch.lock")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        mark_uncertain(&tx)?;
        tx.execute("UPDATE schedules SET enabled=0,next_at=NULL,updated_at=?1 WHERE enabled=1 AND (expires_at<=?1 OR run_count>=max_runs)",[now])?;
        let missed = {
            let mut query =
                tx.prepare("SELECT * FROM schedules WHERE enabled=1 AND next_at<=?1")?;
            let mut rows = query.query([now])?;
            let mut schedules = Vec::new();
            while let Some(row) = rows.next()? {
                schedules.push(decode(row)?);
            }
            schedules
        };
        for job in missed {
            tx.execute(
                "UPDATE schedules SET next_at=?1 WHERE id=?2",
                params![job.spec.trigger.next(now)?, job.id],
            )?;
        }
        tx.commit()?;
        Ok(lease)
    }

    pub async fn run_once(&mut self, cli: &LocalCli, id: &str, now: i64) -> Result<Receipt> {
        let run = self
            .begin_manual(id, None, now)?
            .context("manual dispatch unavailable")?;
        self.dispatch(cli, &run.schedule, run.key, run.dispatch_token.as_deref())
            .await
    }

    pub async fn tick(&mut self, cli: &LocalCli, now: i64) -> Result<Option<Receipt>> {
        let Some(run) = self.begin_due(now, None)? else {
            return Ok(None);
        };
        self.dispatch(cli, &run.schedule, run.key, run.dispatch_token.as_deref())
            .await
            .map(Some)
    }

    /// The embedded host only services Swarms. Existing prompts and Research
    /// jobs remain with the standalone scheduler. Never migrate an idle home.
    pub fn due_swarm(home: &Path, started: i64, now: i64) -> Result<Option<(Self, Invocation)>> {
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
        db.busy_timeout(Duration::from_millis(250))?;
        db.pragma_update(None, "trusted_schema", false)?;
        let version = db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?;
        if !(7..=SCHEMA_VERSION).contains(&version) {
            return Ok(None);
        }
        let due: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM schedules WHERE enabled=1 AND next_at<=?1
             AND json_extract(spec,'$.target.kind')='swarm')",
            [now],
            |row| row.get(0),
        )?;
        if !due {
            return Ok(None);
        }
        drop(db);
        let mut store = Self::open(home)?;
        Ok(store.begin_due(now, Some(started))?.map(|run| (store, run)))
    }

    fn begin_due(&mut self, now: i64, swarm_since: Option<i64>) -> Result<Option<Invocation>> {
        let lock = self.lock("dispatch.lock")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        mark_uncertain(&tx)?;
        let id = tx
            .query_row(
                "SELECT id FROM schedules WHERE enabled=1 AND next_at<=?1
             AND (?2 IS NULL OR json_extract(spec,'$.target.kind')='swarm')
             ORDER BY next_at,id LIMIT 1",
                params![now, swarm_since],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        let Some(id) = id else {
            tx.commit()?;
            return Ok(None);
        };
        let job = get(&tx, &id)?;
        if job.completed(now) {
            tx.execute(
                "UPDATE schedules SET enabled=0,next_at=NULL,updated_at=?1 WHERE id=?2",
                params![now, id],
            )?;
            tx.commit()?;
            return Ok(None);
        }
        let due = job.next_at.context("due schedule missing next time")?;
        let missed = due < now - MISSED_AFTER || swarm_since.is_some_and(|started| due <= started);
        tx.execute(
            "UPDATE schedules SET next_at=?1 WHERE id=?2",
            params![job.spec.trigger.next(now)?, id],
        )?;
        if missed {
            tx.commit()?;
            return Ok(None);
        }
        let (key, token) = history::dispatch_identity(&job);
        reserve(
            &tx,
            &job,
            job.next_at.context("due schedule missing next time")?,
            now,
            &key,
            Reservation::Local(token.as_deref()),
        )?;
        tx.commit()?;
        Ok(Some(Invocation {
            schedule: job,
            key,
            dispatch_token: token,
            _lock: lock,
        }))
    }

    async fn dispatch(
        &mut self,
        cli: &LocalCli,
        job: &Schedule,
        key: String,
        token: Option<&str>,
    ) -> Result<Receipt> {
        let (method, mut params) = job.spec.request();
        if let Some(token) = token {
            params["scheduleDispatchToken"] = json!(token);
        }
        let result = cli.request_private(method, &params, &key).await;
        let status = if result.is_ok() {
            "accepted"
        } else {
            "unknown"
        };
        self.complete_dispatch(job, &key, result.as_ref().ok(), Utc::now().timestamp())?;
        if let Err(error) = result {
            anyhow::bail!(
                "schedule {} outcome unknown ({error}); invocation {key} was not retried",
                job.id
            );
        }
        Ok(Receipt {
            schedule_id: job.id.clone(),
            key,
            status,
            result: result.ok(),
        })
    }
}

fn lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn mark_uncertain(tx: &Connection) -> Result<()> {
    tx.execute(
        "UPDATE schedule_runs SET status='unknown',swarm_dispatch_token_hash=NULL WHERE status='started'",
        [],
    )?;
    tx.execute(
        "UPDATE schedules SET last_status='unknown' WHERE last_status='started'",
        [],
    )?;
    Ok(())
}

enum Reservation<'a> {
    Local(Option<&'a str>),
    Hub,
}

fn reserve(
    tx: &Connection,
    schedule: &Schedule,
    due: i64,
    now: i64,
    key: &str,
    source: Reservation<'_>,
) -> Result<()> {
    ensure!(!schedule.completed(now), "schedule has completed");
    let swarm_token = if let Reservation::Local(token) = source
        && matches!(schedule.spec.target, Target::Swarm { .. })
    {
        Some(history::token_hash(
            token.context("missing swarm dispatch token")?,
        ))
    } else {
        None
    };
    let id = &schedule.id;
    tx.execute(
        "INSERT INTO schedule_runs(invocation,schedule_id,scheduled_for,started,status,swarm_dispatch_token_hash)
         VALUES(?1,?2,?3,?4,'started',?5)",
        params![key, id, due, now, swarm_token],
    )?;
    tx.execute(
        "UPDATE schedules SET last_run=?1,last_status='started',last_attempt_at=?2,updated_at=?2,run_count=run_count+1,
         enabled=CASE WHEN run_count+1>=max_runs THEN 0 ELSE enabled END,
         next_at=CASE WHEN run_count+1>=max_runs THEN NULL ELSE next_at END WHERE id=?3",
        params![key, now, id],
    )?;
    Ok(())
}

fn get(conn: &Connection, id: &str) -> Result<Schedule> {
    let mut query = conn.prepare("SELECT * FROM schedules WHERE id=?1")?;
    let mut rows = query.query([id])?;
    decode(rows.next()?.context("unknown schedule ID")?)
}

fn decode(row: &rusqlite::Row<'_>) -> Result<Schedule> {
    // Read-only import review can open a v2 ledger before a writable upgrade.
    let legacy = row.as_ref().column_count() == 7;
    let last_attempt_at: Option<i64> = row.get(6)?;
    let fallback = last_attempt_at.unwrap_or_default();
    Ok(Schedule {
        id: row.get(0)?,
        spec: serde_json::from_str(&row.get::<_, String>(1)?)?,
        enabled: row.get(2)?,
        next_at: row.get(3)?,
        last_run: row.get(4)?,
        last_status: row.get(5)?,
        last_attempt_at,
        created_at: if legacy { fallback } else { row.get(7)? },
        updated_at: if legacy { fallback } else { row.get(8)? },
        paused_at: if legacy { None } else { row.get(9)? },
        run_count: if legacy {
            u32::from(last_attempt_at.is_some())
        } else {
            row.get(10)?
        },
        max_runs: if legacy { None } else { row.get(11)? },
        expires_at: if legacy { None } else { row.get(12)? },
    })
}
