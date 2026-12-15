use crate::{MigrationReport, records::read, snapshot::Snapshot};
use anyhow::{Context, Result, ensure};
use rusqlite::{Transaction, params};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{net::SocketAddr, path::Path};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Schedule {
    id: String,
    name: Option<String>,
    prompt: String,
    cadence: Cadence,
    target: Target,
    status: Status,
    created_at: String,
    updated_at: String,
    next_run_at: Option<String>,
    last_run_at: Option<String>,
    expires_at: Option<String>,
    max_runs: Option<u64>,
    #[serde(default)]
    runs: Vec<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum Cadence {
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
#[serde(rename_all = "lowercase")]
enum Status {
    Active,
    Paused,
    Completed,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum Target {
    Agent {
        #[serde(rename = "agentId")]
        agent_id: String,
    },
    NewAgent {
        config: ScheduleAgent,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScheduleAgent {
    provider: String,
    cwd: String,
    mode_id: Option<String>,
    model: Option<String>,
    thinking_option_id: Option<String>,
    archive_on_finish: Option<bool>,
    isolation: Option<String>,
    title: Option<String>,
}

pub(crate) fn import(
    snapshot: &Snapshot,
    tx: &Transaction<'_>,
    report: &mut MigrationReport,
) -> Result<()> {
    let root = snapshot.path();
    if snapshot.files.iter().any(|p| p == Path::new("config.json")) {
        let raw: Value = read(&root.join("config.json"))?;
        let safe = settings(&raw, report)?;
        tx.execute(
            "INSERT INTO paseo_import_configuration VALUES (1,?1)",
            [safe.to_string()],
        )?;
    }
    for path in snapshot.files.iter().filter(|p| p.starts_with("schedules")) {
        let schedule: Schedule = read(&root.join(path))?;
        ensure!(
            path.file_stem().and_then(|v| v.to_str()) == Some(&schedule.id)
                && !schedule.id.is_empty()
                && schedule.id.len() <= 128
                && schedule
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
            "invalid Paseo schedule ID"
        );
        ensure!(
            !schedule.prompt.is_empty() && schedule.max_runs != Some(0),
            "invalid Paseo schedule"
        );
        let cadence = match schedule.cadence {
            Cadence::Every { every_ms } => {
                ensure!(every_ms > 0, "invalid Paseo schedule interval");
                json!({"type":"every","everyMs":every_ms})
            }
            Cadence::Cron {
                expression,
                timezone,
            } => {
                ensure!(
                    !expression.trim().is_empty(),
                    "invalid Paseo cron expression"
                );
                json!({"type":"cron","expression":expression,"timezone":timezone})
            }
        };
        let target = match schedule.target {
            Target::Agent { agent_id } => {
                ensure!(
                    uuid::Uuid::parse_str(&agent_id).is_ok(),
                    "invalid Paseo schedule agent ID"
                );
                json!({"type":"agent","agentId":agent_id})
            }
            Target::NewAgent { config } => {
                ensure!(
                    token(&config.provider).is_some() && !config.cwd.trim().is_empty(),
                    "invalid Paseo schedule target"
                );
                json!({"type":"new-agent","config":{
                    "provider":config.provider,"cwd":config.cwd,"modeId":config.mode_id,"model":config.model,
                    "thinkingOptionId":config.thinking_option_id,"archiveOnFinish":config.archive_on_finish,
                    "isolation":config.isolation,"title":config.title
                }})
            }
        };
        let original_status = match schedule.status {
            Status::Active => "active",
            Status::Paused => "paused",
            Status::Completed => "completed",
        };
        let saved = json!({"format":"paseo-schedule-v1","name":schedule.name,"prompt":schedule.prompt,
            "cadence":cadence,"target":target,"sourceStatus":original_status,
            "createdAt":schedule.created_at,"updatedAt":schedule.updated_at,
            "sourceNextRunAt":schedule.next_run_at,"sourceLastRunAt":schedule.last_run_at,
            "expiresAt":schedule.expires_at,"maxRuns":schedule.max_runs,"sourceRunCount":schedule.runs.len()});
        tx.execute(
            "INSERT INTO schedules(id,config,enabled,last_run,next_run) VALUES (?1,?2,0,NULL,NULL)",
            params![schedule.id, saved.to_string()],
        )?;
        report.schedules_disabled += 1;
    }
    Ok(())
}

fn settings(raw: &Value, report: &mut MigrationReport) -> Result<Value> {
    let raw = raw
        .as_object()
        .context("Paseo config.json must be an object")?;
    let mut safe = Map::new();
    if let Some(listen) = raw.get("daemon").and_then(|d| d["listen"].as_str())
        && let Ok(address) = listen.parse::<SocketAddr>()
        && address.ip().is_loopback()
    {
        safe.insert("listen".into(), json!(address.to_string()));
    }
    let mut profiles = Map::new();
    if let Some(providers) = raw
        .get("agents")
        .and_then(|agents| agents["providers"].as_object())
    {
        for (id, settings) in providers {
            if !matches!(
                id.as_str(),
                "codex" | "claude" | "pi" | "omp" | "opencode" | "copilot"
            ) {
                continue;
            }
            let mut profile = Map::new();
            if let Some(enabled) = settings["enabled"].as_bool() {
                profile.insert("disabled".into(), json!(!enabled));
            }
            let mut models = Map::new();
            for key in ["models", "additionalModels"] {
                let Some(items) = settings[key].as_array() else {
                    continue;
                };
                for item in items.iter().take(256) {
                    let Some(model_id) = item["id"].as_str().and_then(token) else {
                        continue;
                    };
                    // Free-form labels/descriptions may contain secrets. The
                    // model ID is the exported display name unless reviewed.
                    let mut model = json!({"id":model_id,"label":model_id});
                    if let Some(default) = item["isDefault"].as_bool() {
                        model["isDefault"] = json!(default);
                    }
                    models.insert(model_id.into(), model);
                }
            }
            if !models.is_empty() {
                profile.insert(
                    "models".into(),
                    Value::Array(models.into_values().collect()),
                );
            }
            if !profile.is_empty() {
                profiles.insert(id.clone(), Value::Object(profile));
            }
        }
    }
    report.configuration_profiles = profiles.len();
    if !profiles.is_empty() {
        safe.insert("providers".into(), Value::Object(profiles));
    }
    Ok(Value::Object(safe))
}

fn token(s: &str) -> Option<&str> {
    (!s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./:".contains(&b))
        && !s.contains("://")
        && !s.starts_with(['-', '/']))
    .then_some(s)
}

pub(crate) fn compatible_mode(provider: &str, mode: Option<&str>) -> Option<&'static str> {
    match (provider, mode?) {
        ("claude", "plan") | ("opencode", "plan") => Some("plan"),
        ("claude", "default") => Some("default"),
        ("claude", "acceptEdits") => Some("acceptEdits"),
        ("opencode", "build") => Some("build"),
        ("omp", "ask") => Some("ask"),
        ("omp", "write") => Some("write"),
        _ => None,
    }
}
