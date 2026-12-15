//! Explicit adoption of disabled schedule records written by the Paseo importer.
use super::{MAX_JOBS, Schedule, Spec, Store, Target, Trigger, get};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};
use uuid::Uuid;

const LIMIT: usize = 1000;
const IMPORT_FORMAT: &str = "pilsner-paseo-import-v1";

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case", tag = "status")]
pub enum ImportReview {
    Ready {
        source_id: String,
        review_key: String,
        spec: Spec,
    },
    Unsupported {
        source_id: String,
        reason: String,
    },
    Adopted {
        source_id: String,
        schedule: Schedule,
    },
    Removed {
        source_id: String,
        schedule_id: String,
    },
}

#[derive(Debug, Serialize)]
pub struct Adoption {
    pub schedule: Schedule,
    pub already_adopted: bool,
}

#[derive(Debug, Serialize)]
pub struct ImportStatus {
    pub source_id: String,
    pub status: &'static str,
    pub reason: Option<String>,
    pub schedule_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SourceSchedule {
    format: String,
    name: Option<String>,
    prompt: String,
    cadence: SourceCadence,
    target: SourceTarget,
    source_status: String,
    expires_at: Option<String>,
    max_runs: Option<u64>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
enum SourceCadence {
    Every {
        #[serde(rename = "everyMs")]
        every_ms: u64,
    },
    Cron {
        expression: String,
        timezone: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum SourceTarget {
    Agent {
        #[serde(rename = "agentId")]
        agent_id: String,
    },
    NewAgent {
        config: SourceAgent,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SourceAgent {
    provider: String,
    cwd: String,
    mode_id: Option<String>,
    model: Option<String>,
    thinking_option_id: Option<String>,
    archive_on_finish: Option<bool>,
    isolation: Option<String>,
    title: Option<String>,
}

struct Candidate {
    source_id: String,
    host_id: String,
    result: Result<(String, Spec)>,
}

pub fn list(home: &Path, now: i64) -> Result<Vec<ImportStatus>> {
    let candidates = load(home, None, now)?;
    let db = read_automation(home)?;
    candidates
        .into_iter()
        .map(|item| {
            let (source_id, status, reason, schedule_id) = match show(db.as_ref(), item)? {
                ImportReview::Ready { source_id, .. } => (source_id, "ready", None, None),
                ImportReview::Unsupported { source_id, reason } => {
                    (source_id, "unsupported", Some(reason), None)
                }
                ImportReview::Adopted {
                    source_id,
                    schedule,
                } => (source_id, "adopted", None, Some(schedule.id)),
                ImportReview::Removed {
                    source_id,
                    schedule_id,
                } => (source_id, "removed", None, Some(schedule_id)),
            };
            Ok(ImportStatus {
                source_id,
                status,
                reason,
                schedule_id,
            })
        })
        .collect()
}

pub fn review(home: &Path, id: &str, now: i64) -> Result<ImportReview> {
    let item = one(home, id, now)?;
    let db = read_automation(home)?;
    show(db.as_ref(), item)
}

pub fn adopt(home: &Path, id: &str, review_key: &str, now: i64) -> Result<Adoption> {
    let item = one(home, id, now)?;
    let (key, spec) = item.result?;
    ensure!(
        key == review_key,
        "review key did not match; review the current source schedule"
    );
    let mut store = Store::open(home)?;
    let tx = store
        .db
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some((stored_key, schedule_id)) = receipt(&tx, &item.host_id, &item.source_id)? {
        ensure!(
            stored_key == key,
            "source changed since this schedule was adopted"
        );
        let schedule = get(&tx, &schedule_id)
            .context("adopted schedule was removed; it will not be silently recreated")?;
        tx.commit()?;
        return Ok(Adoption {
            schedule,
            already_adopted: true,
        });
    }
    let count: i64 = tx.query_row("SELECT count(*) FROM schedules", [], |r| r.get(0))?;
    ensure!(count < MAX_JOBS, "schedule limit reached");
    let schedule_id = format!("sch_{}", Uuid::new_v4().simple());
    tx.execute(
        "INSERT INTO schedules(id,spec,enabled,next_at) VALUES (?1,?2,0,NULL)",
        params![schedule_id, serde_json::to_string(&spec)?],
    )?;
    tx.execute(
        "INSERT INTO imported_schedules VALUES (?1,?2,?3,?4)",
        params![item.host_id, item.source_id, key, schedule_id],
    )?;
    tx.commit()?;
    Ok(Adoption {
        schedule: store.get(&schedule_id)?,
        already_adopted: false,
    })
}

fn show(db: Option<&Connection>, item: Candidate) -> Result<ImportReview> {
    if let Some(db) = db
        && let Some((old_key, schedule_id)) = receipt(db, &item.host_id, &item.source_id)?
    {
        if !db
            .prepare("SELECT 1 FROM schedules WHERE id=?1")?
            .exists([&schedule_id])?
        {
            return Ok(ImportReview::Removed {
                source_id: item.source_id,
                schedule_id,
            });
        }
        if item.result.as_ref().is_ok_and(|(key, _)| *key == old_key) {
            return Ok(ImportReview::Adopted {
                source_id: item.source_id,
                schedule: get(db, &schedule_id)?,
            });
        }
        return Ok(ImportReview::Unsupported {
            source_id: item.source_id,
            reason: "Source changed since this schedule was adopted".into(),
        });
    }
    Ok(match item.result {
        Ok((review_key, spec)) => ImportReview::Ready {
            source_id: item.source_id,
            review_key,
            spec,
        },
        Err(reason) => ImportReview::Unsupported {
            source_id: item.source_id,
            reason: reason.to_string(),
        },
    })
}

fn receipt(db: &Connection, host: &str, id: &str) -> Result<Option<(String, String)>> {
    Ok(db.query_row("SELECT review_key,schedule_id FROM imported_schedules WHERE host_id=?1 AND source_id=?2",
        params![host,id],|r|Ok((r.get(0)?,r.get(1)?))).optional()?)
}

fn read_automation(home: &Path) -> Result<Option<Connection>> {
    let path = home.join("automation/schedules.db");
    if !path.try_exists()? {
        return Ok(None);
    }
    let db = read_db(&path)?;
    let known = db
        .prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name='imported_schedules'")?
        .exists([])?;
    Ok(known.then_some(db))
}

fn read_db(path: &Path) -> Result<Connection> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        "expected a regular schedule database"
    );
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(Duration::from_secs(2))?;
    db.pragma_update(None, "trusted_schema", false)?;
    Ok(db)
}

fn one(home: &Path, id: &str, now: i64) -> Result<Candidate> {
    ensure!(valid_id(id), "invalid imported schedule ID");
    load(home, Some(id), now)?
        .pop()
        .context("no such disabled imported schedule")
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn load(home: &Path, id: Option<&str>, now: i64) -> Result<Vec<Candidate>> {
    let path = home.join("data/pilsner.db");
    if !path.try_exists()? {
        return Ok(Vec::new());
    }
    let mut db = read_db(&path)?;
    let tx = db.transaction()?;
    if !tx
        .prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name='paseo_import_marker'")?
        .exists([])?
    {
        return Ok(Vec::new());
    }
    let host_id: String = tx
        .query_row(
            "SELECT h.id FROM host h JOIN paseo_import_marker m ON m.host_id=h.id
         JOIN imports i ON i.source=m.format WHERE m.format=?1",
            [IMPORT_FORMAT],
            |r| r.get(0),
        )
        .context("host has no verified Paseo import receipt")?;
    let mut query=tx.prepare(
        "SELECT id,config,enabled,last_run,next_run FROM schedules WHERE (?1 IS NULL OR id=?1) ORDER BY id LIMIT 1001"
    )?;
    let mut rows = query.query([id])?;
    let mut candidates = Vec::new();
    while let Some(row) = rows.next()? {
        ensure!(candidates.len() < LIMIT, "too many imported schedules");
        let source_id: String = row.get(0)?;
        let body: String = row.get(1)?;
        let enabled: bool = row.get(2)?;
        let last: Option<i64> = row.get(3)?;
        let next: Option<i64> = row.get(4)?;
        let result = (|| {
            ensure!(valid_id(&source_id), "invalid imported schedule ID");
            ensure!(
                !enabled && last.is_none() && next.is_none(),
                "source row is not an inert imported schedule"
            );
            ensure!(
                body.len() <= 256 * 1024,
                "imported schedule exceeds size limit"
            );
            let source: SourceSchedule = serde_json::from_str(&body)
                .map_err(|_| anyhow::anyhow!("unsupported imported schedule shape"))?;
            ensure!(
                source.format == "paseo-schedule-v1",
                "unsupported imported schedule format"
            );
            let spec = convert(&tx, &source_id, source, now)?;
            let mut hash = Sha256::new();
            for bytes in [
                b"pilsner-adoption-v1".as_slice(),
                host_id.as_bytes(),
                source_id.as_bytes(),
                body.as_bytes(),
                &serde_json::to_vec(&spec)?,
            ] {
                hash.update((bytes.len() as u64).to_be_bytes());
                hash.update(bytes);
            }
            Ok((format!("{:x}", hash.finalize()), spec))
        })();
        candidates.push(Candidate {
            source_id,
            host_id: host_id.clone(),
            result,
        });
    }
    Ok(candidates)
}

fn convert(db: &Connection, id: &str, source: SourceSchedule, now: i64) -> Result<Spec> {
    ensure!(
        matches!(source.source_status.as_str(), "active" | "paused"),
        "completed schedules cannot be adopted"
    );
    ensure!(
        source.expires_at.is_none() && source.max_runs.is_none(),
        "schedule expiry and run limits cannot be represented"
    );
    let trigger = match source.cadence {
        SourceCadence::Every { every_ms } => {
            ensure!(
                every_ms.is_multiple_of(1000),
                "subsecond heartbeat cannot be represented"
            );
            Trigger::Heartbeat {
                seconds: (every_ms / 1000)
                    .try_into()
                    .context("heartbeat interval is too long")?,
            }
        }
        SourceCadence::Cron {
            expression,
            timezone,
        } => {
            ensure!(
                timezone
                    .as_deref()
                    .is_none_or(|zone| matches!(zone, "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT")),
                "only UTC cron schedules can be adopted"
            );
            // Paseo and Croner can disagree on day combinations for stepped
            // wildcards and advanced dialect syntax.
            let fields: Vec<_> = expression.split_whitespace().collect();
            ensure!(
                fields.len() == 5
                    && expression
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b" */,-\t".contains(&b)),
                "unsupported cron expression"
            );
            ensure!(
                [fields[2], fields[4]]
                    .into_iter()
                    .all(|f| !f.contains('*') || f == "*"),
                "stepped or combined day wildcards cannot be adopted"
            );
            Trigger::Cron { expression }
        }
    };
    let target = match source.target {
        SourceTarget::Agent { agent_id } => {
            ensure!(
                db.prepare(
                    "SELECT 1 FROM agents a JOIN workspaces w ON w.id=a.workspace_id
                            WHERE a.id=?1 AND a.archived=0 AND w.archived=0"
                )?
                .exists([&agent_id])?,
                "target agent is missing or archived"
            );
            Target::Agent { id: agent_id }
        }
        SourceTarget::NewAgent { config } => {
            ensure!(
                config
                    .isolation
                    .as_deref()
                    .is_none_or(|value| value == "local"),
                "worktree or unknown schedule isolation cannot be represented"
            );
            ensure!(
                config.archive_on_finish != Some(true) && config.thinking_option_id.is_none(),
                "archive-on-finish and thinking overrides cannot be represented"
            );
            ensure!(
                matches!(
                    config.provider.as_str(),
                    "claude" | "codex" | "copilot" | "opencode" | "pi" | "omp"
                ),
                "custom provider schedule targets cannot be adopted"
            );
            ensure!(
                config.mode_id.as_deref().is_none_or(|mode| matches!(
                    (config.provider.as_str(), mode),
                    ("claude", "plan" | "default" | "acceptEdits")
                        | ("opencode", "build" | "plan")
                        | ("omp", "ask" | "write")
                )),
                "the target's provider mode cannot be represented"
            );
            ensure!(
                Path::new(&config.cwd).is_absolute(),
                "target directory is not absolute"
            );
            let mut matches = db.prepare(
                "SELECT id FROM workspaces WHERE cwd=?1 AND archived=0 ORDER BY id LIMIT 2",
            )?;
            let mut rows = matches.query([&config.cwd])?;
            let workspace = rows
                .next()?
                .context("no active workspace has the exact target directory")?
                .get(0)?;
            ensure!(
                rows.next()?.is_none(),
                "multiple active workspaces have the target directory"
            );
            Target::WorkspaceAgent {
                id: workspace,
                provider: config.provider,
                model: config.model,
                mode_id: config.mode_id,
                title: config.title,
                archive_on_finish: None,
            }
        }
    };
    let spec = Spec {
        name: source
            .name
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| format!("Paseo schedule {id}")),
        target,
        prompt: source.prompt,
        trigger,
    };
    spec.validate()?;
    spec.trigger.next(now)?;
    Ok(spec)
}
