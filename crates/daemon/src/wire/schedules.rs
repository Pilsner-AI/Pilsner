//! Graphical schedule RPCs and the local service share a single receipt store.
use super::*;
use crate::dispatch::string;
use chrono::{DateTime, SecondsFormat, Utc};
use pilsner_automation::{Limits, Run, Schedule, Spec, Store as Schedules, Target, Trigger};
use uuid::Uuid;

fn stamp(value: i64) -> Result<String> {
    Ok(DateTime::from_timestamp(value, 0)
        .context("invalid schedule timestamp")?
        .to_rfc3339_opts(SecondsFormat::Secs, true))
}

fn cadence(value: &Value) -> Result<Trigger> {
    Ok(match value["type"].as_str() {
        Some("every") => {
            let ms = value["everyMs"].as_u64().context("missing interval")?;
            ensure!(
                ms > 0 && ms.is_multiple_of(1000),
                "schedule interval must be whole seconds"
            );
            Trigger::Heartbeat {
                seconds: (ms / 1000).try_into()?,
            }
        }
        Some("cron") => {
            let expression = string(value, "expression")?;
            if let Some(timezone) = value["timezone"].as_str() {
                Trigger::ZonedCron {
                    expression,
                    timezone: timezone.to_string(),
                }
            } else {
                Trigger::Cron { expression }
            }
        }
        _ => anyhow::bail!("unknown schedule cadence"),
    })
}

fn guid(id: &str) -> Result<String> {
    Ok(Uuid::parse_str(id.strip_prefix("agt_").unwrap_or(id))
        .context("invalid agent identity")?
        .to_string())
}

async fn target(h: &Host, input: &Value) -> Result<Target> {
    match input["type"].as_str() {
        Some("agent" | "self") => {
            let text = string(input, "agentId")?;
            let guid = Uuid::parse_str(&text)?;
            let id =
                h.db.call(move |db| {
                    let a = db
                        .agent(&text)
                        .or_else(|_| db.agent(&format!("agt_{}", guid.simple())))?;
                    db.queue_revision(&a.id)?;
                    Ok(a.id)
                })
                .await?;
            Ok(Target::Agent { id })
        }
        Some("new-agent") => {
            let c = &input["config"];
            ensure!(c["archiveOnFinish"]!=true && c["isolation"].as_str().is_none_or(|v|v=="local")
                && ["thinkingOptionId","systemPrompt","mcpServers","featureValues","providerOptions"].iter().all(|key|c[key].is_null() || c[key].as_object().is_some_and(|o|o.is_empty())),
                "unsupported scheduled-agent settings");
            let cwd = string(c, "cwd")?;
            let id =
                h.db.call(move |db| {
                    let mut matches = db.workspaces(false)?.into_iter().filter(|w| w.cwd == cwd);
                    let w = matches
                        .next()
                        .context("target workspace is not registered")?;
                    ensure!(
                        matches.next().is_none(),
                        "multiple workspaces share this directory"
                    );
                    Ok(w.id)
                })
                .await?;
            let opt = |k: &str| c[k].as_str().map(str::to_owned);
            Ok(Target::WorkspaceAgent {
                id,
                provider: string(c, "provider")?,
                model: opt("model"),
                mode_id: opt("modeId"),
                title: opt("title"),
            })
        }
        _ => anyhow::bail!("unsupported schedule target"),
    }
}

async fn invoke(
    h: &Arc<Host>,
    principal: &access::Principal,
    id: String,
    request: String,
) -> Result<()> {
    let home = h.home.clone();
    let (mut store, invocation) = tokio::task::spawn_blocking(move || -> Result<_> {
        let mut store = Schedules::open(&home)?;
        let invocation = store.begin_manual(&id, Some(&request), Utc::now().timestamp())?;
        Ok((store, invocation))
    })
    .await??;
    let Some(invocation) = invocation else {
        return Ok(());
    };
    let (method, params) = invocation.schedule.spec.request();
    let outcome = async {
        principal.check(h.policy.as_ref(), method, &params)?;
        h.dispatch(principal, method, params, invocation.key.clone())
            .await
    }
    .await;
    tokio::task::spawn_blocking(move || -> Result<()> {
        store.finish(invocation, outcome.as_ref().ok(), Utc::now().timestamp())?;
        outcome.map(|_| ())
    })
    .await?
}

pub(super) fn handles(kind: &str) -> bool {
    matches!(
        kind,
        "schedule/list"
            | "schedule/inspect"
            | "schedule/logs"
            | "schedule/create"
            | "schedule/pause"
            | "schedule/resume"
            | "schedule/update"
            | "schedule/delete"
            | "schedule/run-once"
    )
}

async fn perform(
    h: &Arc<Host>,
    principal: &access::Principal,
    m: &Value,
    kind: &str,
) -> Result<Value> {
    let request = string(m, "requestId")?;
    let now = Utc::now().timestamp();
    let mut id = m["scheduleId"].as_str().unwrap_or_default().to_owned();
    if kind == "schedule/create" {
        let spec = Spec {
            name: m["name"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Scheduled task")
                .into(),
            trigger: cadence(&m["cadence"])?,
            target: target(h, &m["target"]).await?,
            prompt: string(m, "prompt")?,
        };
        let limits = Limits {
            max_runs: m
                .get("maxRuns")
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()?,
            expires_at: m["expiresAt"]
                .as_str()
                .map(DateTime::parse_from_rfc3339)
                .transpose()?
                .map(|d| d.timestamp()),
        };
        let home = h.home.clone();
        let key = request.clone();
        let (job, created) = tokio::task::spawn_blocking(move || {
            Schedules::open(&home)?.create(spec, true, now, limits, Some(&key))
        })
        .await??;
        id = job.id;
        if created && m["runOnCreate"] == true {
            invoke(h, principal, id.clone(), request).await?;
        }
    } else if kind == "schedule/run-once" {
        invoke(h, principal, id.clone(), request).await?;
    }
    let dirs =
        h.db.call(|db| {
            Ok(db
                .workspaces(false)?
                .into_iter()
                .chain(db.workspaces(true)?)
                .map(|w| (w.id, w.cwd))
                .collect::<HashMap<_, _>>())
        })
        .await?;
    let home = h.home.clone();
    let input = m.clone();
    let action = kind.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut store = Schedules::open(&home)?;
        let schedule = match action.as_str() {
            "schedule/list" => {
                let schedules = store
                    .list()?
                    .into_iter()
                    .map(|s| project(&store, s, &dirs, false, now))
                    .collect::<Result<Vec<_>>>()?;
                return Ok(json!({"schedules":schedules,"error":null}));
            }
            "schedule/logs" => return Ok(json!({"runs":logs(&store,&id)?,"error":null})),
            "schedule/pause" | "schedule/resume" => {
                store.enable(&id, action == "schedule/resume", now)?
            }
            "schedule/delete" => {
                store.remove(&id)?;
                return Ok(json!({"scheduleId":id,"error":null}));
            }
            "schedule/update" => {
                ensure!(
                    ["maxRuns", "expiresAt", "newAgentConfig"]
                        .iter()
                        .all(|k| input.get(k).is_none()),
                    "limit and target changes require a new schedule"
                );
                let name = input
                    .get("name")
                    .map(|v| v.as_str().unwrap_or("Scheduled task").to_owned());
                let prompt = input["prompt"].as_str().map(str::to_owned);
                let trigger = input.get("cadence").map(cadence).transpose()?;
                store.edit(&id, name, prompt, trigger, now)?
            }
            _ => store.get(&id)?,
        };
        let detailed = matches!(
            action.as_str(),
            "schedule/inspect" | "schedule/run-once" | "schedule/update"
        );
        Ok(json!({"schedule":project(&store,schedule,&dirs,detailed,now)?,"error":null}))
    })
    .await?
}

pub(super) async fn handle(h: &Arc<Host>, principal: &access::Principal, m: &Value) -> Value {
    let kind = m["type"].as_str().unwrap_or("");
    let mut reply = match perform(h, principal, m, kind).await {
        Ok(reply) => reply,
        Err(e) => {
            let mut v = match kind {
                "schedule/list" => json!({"schedules":[]}),
                "schedule/logs" => json!({"runs":[]}),
                "schedule/delete" => json!({"scheduleId":m["scheduleId"]}),
                _ => json!({"schedule":null}),
            };
            v["error"] = json!(e.to_string());
            v
        }
    };
    reply["requestId"] = m["requestId"].clone();
    session_frame(&format!("{kind}/response"), reply)
}

fn run_payload(row: Run) -> Result<Value> {
    let (state, error) = match row.status.as_str() {
        "started" => ("running", None),
        "accepted" => ("succeeded", None),
        _ => (
            "failed",
            Some("Dispatch was not confirmed. Check the original agent before retrying."),
        ),
    };
    Ok(
        json!({"id":row.key,"scheduledFor":stamp(row.scheduled_for)?,"startedAt":stamp(row.started)?,
        "endedAt":row.ended.map(stamp).transpose()?,"status":state,"agentId":row.agent_id.as_deref().map(guid).transpose()?,
        "workspaceId":row.workspace_id,"output":null,"error":error}),
    )
}

fn logs(store: &Schedules, id: &str) -> Result<Vec<Value>> {
    store.runs(id)?.into_iter().map(run_payload).collect()
}

fn project(
    store: &Schedules,
    s: Schedule,
    dirs: &HashMap<String, String>,
    detail: bool,
    now: i64,
) -> Result<Value> {
    let cadence = match &s.spec.trigger {
        Trigger::Cron { expression } => {
            json!({"type":"cron","expression":expression,"timezone":"UTC"})
        }
        Trigger::ZonedCron {
            expression,
            timezone,
        } => json!({"type":"cron","expression":expression,"timezone":timezone}),
        Trigger::Heartbeat { seconds } => {
            json!({"type":"every","everyMs":u64::from(*seconds)*1000})
        }
    };
    let target = match &s.spec.target {
        Target::Agent { id } => json!({"type":"agent","agentId":guid(id)?}),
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
        } => {
            let cwd = dirs.get(id).context("schedule workspace is missing")?;
            let mut config = json!({"provider":provider,"cwd":cwd,"isolation":"local"});
            if let Some(model) = model {
                config["model"] = json!(model);
            }
            if let Target::WorkspaceAgent { mode_id, title, .. } = &s.spec.target {
                if let Some(mode) = mode_id {
                    config["modeId"] = json!(mode);
                }
                if let Some(title) = title {
                    config["title"] = json!(title);
                }
            }
            json!({"type":"new-agent","config":config})
        }
    };
    let status = if s.completed(now) {
        "completed"
    } else if s.enabled {
        "active"
    } else {
        "paused"
    };
    let mut data = json!({"id":s.id,"name":s.spec.name,"prompt":s.spec.prompt,"target":target,"cadence":cadence,
        "status":status,"createdAt":stamp(s.created_at)?,"updatedAt":stamp(s.updated_at)?,
        "nextRunAt":s.next_at.filter(|_|status=="active").map(stamp).transpose()?,
        "lastRunAt":s.last_attempt_at.map(stamp).transpose()?,"pausedAt":s.paused_at.map(stamp).transpose()?,
        "expiresAt":s.expires_at.map(stamp).transpose()?,"maxRuns":s.max_runs});
    if detail {
        data["runs"] = json!(logs(store, &s.id)?);
    }
    Ok(data)
}
