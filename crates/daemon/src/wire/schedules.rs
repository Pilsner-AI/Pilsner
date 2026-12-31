//! Graphical schedule RPCs and the local service share a single receipt store.
use super::*;
use crate::dispatch::string;
use chrono::{DateTime, SecondsFormat, Utc};
use pilsner_automation::{
    Limits, NewAgentEdit, Run, Schedule, Spec, Store as Schedules, Target, Trigger, interval_cron,
};
use uuid::Uuid;

#[path = "schedule_patch.rs"]
mod schedule_patch;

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

fn worktree_option(config: &Value, default: bool) -> Result<bool> {
    match config.get("isolation") {
        None => Ok(default),
        Some(value) if value == "local" => Ok(false),
        Some(value) if value == "worktree" => Ok(true),
        _ => anyhow::bail!("isolation must be local or worktree"),
    }
}

fn validate_source(db: &Store, source: &Workspace, worktree: bool) -> Result<()> {
    ensure!(!source.archived, "target workspace is archived");
    if worktree {
        ensure!(
            matches!(
                source.kind.as_str(),
                "worktree" | "checkout" | "local_checkout"
            ) && db.project(&source.project_id)?.kind == "git",
            "worktree isolation requires a registered Git checkout"
        );
    }
    Ok(())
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
            let worktree = worktree_option(c, false)?;
            ensure!(c.get("archiveOnFinish").is_none_or(Value::is_boolean)
                && ["systemPrompt","mcpServers","featureValues","providerOptions"].iter().all(|key|c[key].is_null() || c[key].as_object().is_some_and(|o|o.is_empty())),
                "unsupported scheduled-agent settings");
            let cwd = string(c, "cwd")?;
            let id =
                h.db.call(move |db| {
                    let source = db.schedule_source(&cwd)?;
                    validate_source(db, &source, worktree)?;
                    Ok(source.id)
                })
                .await?;
            let opt = |k: &str| c[k].as_str().map(str::to_owned);
            let thinking_option_id = crate::agent_config::choice(&c["thinkingOptionId"])?;
            if thinking_option_id.is_some() {
                let mut launch = h.config.read().await.catalog.launch(
                    &string(c, "provider")?,
                    &string(c, "cwd")?,
                    "",
                    &pilsner_catalog::LaunchOptions {
                        model: opt("model"),
                        mode_id: opt("modeId"),
                        ..Default::default()
                    },
                )?;
                launch.select_thinking(thinking_option_id.clone())?;
            }
            Ok(Target::WorkspaceAgent {
                id,
                provider: string(c, "provider")?,
                model: opt("model"),
                mode_id: opt("modeId"),
                thinking_option_id,
                title: opt("title"),
                worktree,
                archive_on_finish: Some(c["archiveOnFinish"].as_bool().unwrap_or(true)),
            })
        }
        Some("swarm") => {
            ensure!(
                input.as_object().is_some_and(|o| o.len() == 6),
                "invalid Swarm schedule target"
            );
            Ok(Target::Swarm {
                swarm_id: string(input, "swarmId")?,
                workspace_id: string(input, "workspaceId")?,
                target_host_id: string(input, "targetHostId")?,
                policy_revision: input["policyRevision"]
                    .as_i64()
                    .context("missing Swarm policy revision")?,
                definition_digest: string(input, "definitionDigest")?,
            })
        }
        Some("experiment") => {
            ensure!(
                input.as_object().is_some_and(|o| o.len() == 4),
                "invalid experiment schedule target"
            );
            Ok(Target::Experiment {
                experiment_id: string(input, "experimentId")?,
                workspace_id: string(input, "workspaceId")?,
                target_host_id: string(input, "targetHostId")?,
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
    new_agent_only: bool,
) -> Result<()> {
    let home = h.home.clone();
    let schedule_owner = experiments::schedule_owner(h, principal);
    let lookup = id.clone();
    let (mut store, observed) = tokio::task::spawn_blocking(move || -> Result<_> {
        let store = Schedules::open(&home)?;
        let schedule = store.get(&lookup)?;
        ensure!(
            !matches!(schedule.spec.target, Target::Experiment { .. }) || schedule_owner,
            "experiment scheduling requires the authenticated local owner"
        );
        if new_agent_only {
            require_new_agent(&schedule)?;
        }
        Ok((store, schedule))
    })
    .await??;
    if matches!(&observed.spec.target, Target::Swarm { .. }) {
        swarm::schedule::review(h, principal, observed.spec.request().1, "schedule/run-once")
            .await?;
    }
    if matches!(&observed.spec.target, Target::Experiment { .. }) {
        let (method, args) = observed.spec.request();
        principal.check(h.policy.as_ref(), method, &args)?;
        let host = Arc::clone(h);
        let actor = principal.clone();
        h.db.call(move |db| {
            experiments::authorize_schedule(db, &host, &actor, &args)?;
            actor.check(host.policy.as_ref(), "schedule/run-once", &args)
        })
        .await?;
    }
    let (mut store, invocation) = tokio::task::spawn_blocking(move || -> Result<_> {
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
        if method == swarm::schedule::DISPATCH {
            let token = invocation
                .dispatch_token()
                .context("missing scheduler dispatch token")?;
            return swarm::schedule::dispatch(
                h,
                principal,
                params,
                invocation.key.clone(),
                token.to_owned(),
            )
            .await;
        }
        if method == "experiment.schedule.dispatch" {
            return experiments::launch_schedule(
                h,
                principal,
                params,
                &invocation.key,
                invocation.schedule.expires_at,
            )
            .await;
        }
        if method == "agent.send" {
            principal.check(h.policy.as_ref(), "schedule/run-once", &params)?;
            return h
                .scheduled_prompt_action(
                    principal.clone(),
                    &params,
                    invocation.key.clone(),
                    invocation.schedule.spec.name.clone(),
                )
                .await;
        }
        // A manual schedule nests another dispatch under the current socket handler.
        Box::pin(h.dispatch(principal, method, params, invocation.key.clone())).await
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

async fn heartbeat_summaries(h: &Host, principal: &access::Principal, now: i64) -> Result<Value> {
    let home = h.home.clone();
    let rows = tokio::task::spawn_blocking(move || -> Result<Vec<_>> {
        let store = Schedules::open(&home)?;
        let dirs = HashMap::new();
        let mut rows = Vec::new();
        for job in store.heartbeat_summaries(now)? {
            let Target::Agent { id } = &job.spec.target else {
                continue;
            };
            rows.push((id.clone(), project(&store, job, &dirs, false, now, false)?));
        }
        Ok(rows)
    })
    .await??;
    let policy = h.policy.clone();
    let actor = principal.clone();
    h.db.call(move |db| {
        let mut summaries=Vec::new();
        for (id, item) in rows {
            let Some(agent)=db.visible_agent(&id)? else {continue};
            if agent.archived || db.workspace(&agent.workspace_id)?.archived {continue;}
            let scope=json!({"id":id,"agentId":id,"workspaceId":agent.workspace_id,"scheduleId":item["id"]});
            let allowed=|method|actor.check(policy.as_ref(),method,&scope).is_ok();
            if allowed("agent.get") && allowed("schedule/inspect") && allowed("schedule/list")
                && actor.check(policy.as_ref(),"workspace.get",&json!({"id":agent.workspace_id,"workspaceId":agent.workspace_id})).is_ok() {
                summaries.push(item);
            }
        }
        Ok(json!({"schedules":summaries,"error":null}))
    }).await
}

async fn perform(
    h: &Arc<Host>,
    principal: &access::Principal,
    m: &Value,
    kind: &str,
    new_agent_only: bool,
) -> Result<Value> {
    let request = string(m, "requestId")?;
    ensure!(
        m.get("toolPolicy").is_none() && m["target"]["config"].get("toolPolicy").is_none(),
        "toolPolicy is not supported for schedules"
    );
    let now = Utc::now().timestamp();
    if kind == "schedule/list" && !new_agent_only && m.get("pilsnerHeartbeatSummaries").is_some() {
        ensure!(
            m["pilsnerHeartbeatSummaries"] == true,
            "Invalid heartbeat summary request"
        );
        return heartbeat_summaries(h, principal, now).await;
    }
    let mut id = m["scheduleId"].as_str().unwrap_or_default().to_owned();
    if !new_agent_only
        && kind == "schedule/update"
        && ["newAgentConfig", "maxRuns", "expiresAt", "expiresIn"]
            .iter()
            .any(|k| m.get(k).is_some())
    {
        let update = schedule_patch::graphical(m)?;
        let result = change_new_agent(h, principal, kind, &update, request, false).await?;
        return Ok(json!({"schedule":result,"error":null}));
    }
    if kind == "schedule/create" {
        // Keep an existing agent present from resolution to schedule commit.
        let target_guard = if !new_agent_only && m["target"]["type"] == "agent" {
            Some(h.agent_target_edits.clone().lock_owned().await)
        } else {
            None
        };
        let spec = if new_agent_only {
            create_mcp_spec(h, m).await?
        } else {
            Spec {
                name: m["name"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Scheduled task")
                    .into(),
                trigger: cadence(&m["cadence"])?,
                target: target(h, &m["target"]).await?,
                prompt: if matches!(m["target"]["type"].as_str(), Some("experiment" | "swarm")) {
                    ensure!(
                        m.get("prompt").is_none_or(|v| v == ""),
                        "workflow schedules do not have a prompt"
                    );
                    String::new()
                } else {
                    string(m, "prompt")?
                },
            }
        };
        if matches!(&spec.target, Target::Swarm { .. }) {
            ensure!(
                m.get("runOnCreate").is_none_or(|v| v == false),
                "start a Swarm separately after scheduling"
            );
            swarm::schedule::review(h, principal, spec.request().1, "schedule/create").await?;
        }
        if matches!(&spec.target, Target::Experiment { .. }) {
            let host = Arc::clone(h);
            let actor = principal.clone();
            let (_, args) = spec.request();
            h.db.call(move |db| {
                experiments::authorize_schedule(db, &host, &actor, &args)?;
                actor.check(host.policy.as_ref(), "schedule/create", &args)
            })
            .await?;
        }
        let max_runs = m
            .get("maxRuns")
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()?;
        ensure!(
            m.get("expiresAt").is_none() || m.get("expiresIn").is_none(),
            "only one expiry may be supplied"
        );
        let expires_after = m
            .get("expiresIn")
            .map(|v| expiry_seconds(v.as_str().context("invalid relative expiry")?))
            .transpose()?;
        let expires_at = m["expiresAt"]
            .as_str()
            .map(DateTime::parse_from_rfc3339)
            .transpose()?
            .map(|d| d.timestamp());
        let home = h.home.clone();
        let key = request.clone();
        let (job, created) = tokio::task::spawn_blocking(move || {
            let _target_guard = target_guard;
            let mut store = Schedules::open(&home)?;
            if let Some(seconds) = expires_after {
                store.create_with_relative_expiry(spec, true, now, max_runs, seconds, Some(&key))
            } else {
                store.create(
                    spec,
                    true,
                    now,
                    Limits {
                        max_runs,
                        expires_at,
                    },
                    Some(&key),
                )
            }
        })
        .await??;
        id = job.id;
        if created && m["runOnCreate"] == true {
            invoke(h, principal, id.clone(), request, new_agent_only).await?;
        }
    } else if kind == "schedule/run-once" {
        invoke(h, principal, id.clone(), request, new_agent_only).await?;
    }
    if kind == "schedule/resume" && !new_agent_only {
        let home = h.home.clone();
        let lookup = id.clone();
        let spec = tokio::task::spawn_blocking(move || -> Result<_> {
            Ok(Schedules::open(&home)?.get(&lookup)?.spec)
        })
        .await??;
        if matches!(spec.target, Target::Swarm { .. }) {
            swarm::schedule::review(h, principal, spec.request().1, "schedule/resume").await?;
        }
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
    let actor = principal.clone();
    let schedule_owner = experiments::schedule_owner(h, principal);
    let swarm_owner = !new_agent_only && swarm::schedule::owner(h, principal);
    let policy = h.policy.clone();
    tokio::task::spawn_blocking(move || {
        let mut store = Schedules::open(&home)?;
        if action != "schedule/list" {
            let spec = store.get(&id)?.spec;
            let owner = match spec.target {
                Target::Swarm { .. } => Some(swarm_owner),
                Target::Experiment { .. } => Some(schedule_owner),
                _ => None,
            };
            if let Some(allowed) = owner {
                ensure!(allowed, "workflow scheduling requires the authenticated local owner");
                actor.check(policy.as_ref(), &action, &spec.request().1)?;
                if matches!(spec.target, Target::Swarm { .. }) && !matches!(action.as_str(), "schedule/pause" | "schedule/delete") {
                    actor.check(policy.as_ref(), "workspace.swarm.inspect.request", &spec.request().1)?;
                }
                ensure!(action != "schedule/update", "workflow schedule targets and limits cannot be edited");
            }
        }
        // Schedule IDs are never reused; editing cannot change a target's variant.
        let scoped = if new_agent_only && action != "schedule/list" {
            let schedule = store.get(&id)?;
            require_new_agent(&schedule)?;
            Some(schedule)
        } else {
            None
        };
        let schedule = match action.as_str() {
            "schedule/list" => {
                let schedules = store
                    .list()?
                    .into_iter()
                    .filter(|s| (!new_agent_only || is_new_agent(s))
                        && match s.spec.target {
                            Target::Swarm { .. } => swarm_owner && ["schedule/list", "workspace.swarm.inspect.request"]
                                .iter().all(|method| actor.check(policy.as_ref(),method, &s.spec.request().1).is_ok()),
                            Target::Experiment { .. } => schedule_owner && actor.check(policy.as_ref(), "schedule/list", &s.spec.request().1).is_ok(),
                            _ => true,
                        })
                    .map(|s| project(&store, s, &dirs, false, now, new_agent_only))
                    .collect::<Result<Vec<_>>>()?;
                return Ok(json!({"schedules":schedules,"error":null}));
            }
            "schedule/logs" => {
                let mut runs = logs(&store, &id)?;
                if new_agent_only {
                    runs.reverse();
                }
                return Ok(json!({"runs":runs,"error":null}));
            }
            "schedule/pause" | "schedule/resume" => {
                if let Some(schedule) = &scoped {
                    ensure!(!schedule.completed(now), "schedule has completed");
                }
                store.enable(&id, action == "schedule/resume", now)?
            }
            "schedule/delete" => {
                // Delete under the dispatch lock without pausing first. A failed
                // authorization or competing edit must leave recurring work intact.
                let spec = store.get(&id)?.spec;
                match &spec.target {
                    Target::Experiment { .. } | Target::Swarm { .. } => store.remove_workflow(&id, &spec)?,
                    Target::Agent { id: agent } => {
                        actor.check(policy.as_ref(), &action, &json!({"scheduleId":id,"agentId":agent}))?;
                        store.remove_heartbeat(&id, agent)?;
                    }
                    Target::Workspace { id: workspace, .. }
                    | Target::WorkspaceAgent { id: workspace, .. } => {
                        actor.check(policy.as_ref(), &action, &json!({
                            "scheduleId":id,"workspaceId":workspace,"cwd":dirs.get(workspace)
                        }))?;
                        store.remove_new_agent(&id, &spec)?;
                    }
                }
                return Ok(json!({"scheduleId":id,"error":null}));
            }
            "schedule/update" => {
                let name = input
                    .get("name")
                    .map(|v| v.as_str().unwrap_or("Scheduled task").to_owned());
                let prompt = input["prompt"].as_str().map(str::to_owned);
                let trigger = input.get("cadence").map(cadence).transpose()?;
                store.edit(&id, name, prompt, trigger, now)?
            }
            _ => match scoped {
                Some(schedule) => schedule,
                None => store.get(&id)?,
            },
        };
        let detailed = matches!(
            action.as_str(),
            "schedule/inspect" | "schedule/run-once" | "schedule/update"
        );
        if new_agent_only && matches!(action.as_str(), "schedule/pause" | "schedule/resume") {
            return Ok(json!({"success":true}));
        }
        Ok(json!({"schedule":project(&store, schedule, &dirs, detailed, now, new_agent_only)?,"error":null}))
    })
    .await?
}

pub(super) async fn handle(h: &Arc<Host>, principal: &access::Principal, m: &Value) -> Value {
    let kind = m["type"].as_str().unwrap_or("");
    let mut reply = match perform(h, principal, m, kind, false).await {
        Ok(reply) => {
            #[cfg(unix)]
            if matches!(kind, "schedule/pause" | "schedule/delete")
                && let Some(id) = m["scheduleId"].as_str()
            {
                h.hub_pickups.stop(id);
                h.hub_swarm_pickups.stop(id);
            }
            reply
        }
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
            Some(
                "Dispatch was not confirmed. Check the original agent or workflow before retrying.",
            ),
        ),
    };
    let mut payload = json!({"id":row.key,"scheduledFor":stamp(row.scheduled_for)?,"startedAt":stamp(row.started)?,
        "endedAt":row.ended.map(stamp).transpose()?,"status":state,"agentId":row.agent_id.as_deref().map(guid).transpose()?,
        "workspaceId":row.workspace_id,"output":null,"error":error});
    if let Some(run) = row.experiment_run_id {
        payload["experimentRunId"] = json!(run);
    }
    if let Some(run) = row.swarm_run_id {
        payload["swarmRunId"] = json!(run);
    }
    Ok(payload)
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
    mcp: bool,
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
        Target::Swarm { .. } => {
            let mut scope = s.spec.request().1;
            scope["type"] = json!("swarm");
            scope
        }
        Target::Experiment {
            experiment_id,
            workspace_id,
            target_host_id,
        } => {
            json!({"type":"experiment","experimentId":experiment_id,"workspaceId":workspace_id,"targetHostId":target_host_id})
        }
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
            if mcp {
                config["archiveOnFinish"] = json!(false);
            }
            if let Some(model) = model {
                config["model"] = json!(model);
            }
            if let Target::WorkspaceAgent {
                mode_id,
                thinking_option_id,
                title,
                archive_on_finish,
                worktree,
                ..
            } = &s.spec.target
            {
                if *worktree {
                    config["isolation"] = json!("worktree");
                }
                if let Some(archive) = archive_on_finish {
                    config["archiveOnFinish"] = json!(archive);
                }
                if let Some(mode) = mode_id {
                    config["modeId"] = json!(mode);
                }
                if let Some(choice) = thinking_option_id {
                    config["thinkingOptionId"] = json!(choice);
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
    let name = (!s.spec.name.is_empty()).then_some(&s.spec.name);
    let mut data = json!({"id":s.id,"name":name,"prompt":s.spec.prompt,"target":target,"cadence":cadence,
        "status":status,"createdAt":stamp(s.created_at)?,"updatedAt":stamp(s.updated_at)?,
        "nextRunAt":s.next_at.filter(|_|status=="active").map(stamp).transpose()?,
        "lastRunAt":s.last_attempt_at.map(stamp).transpose()?,"pausedAt":s.paused_at.map(stamp).transpose()?,
        "expiresAt":s.expires_at.map(stamp).transpose()?,"maxRuns":s.max_runs});
    if detail {
        let mut runs = logs(store, &s.id)?;
        if mcp {
            runs.reverse();
        }
        data["runs"] = json!(runs);
    }
    Ok(data)
}

pub(super) fn mcp_resolves_resource(action: &str) -> bool {
    matches!(
        action,
        "schedule.tools.create-heartbeat"
            | "schedule.tools.update-heartbeat"
            | "schedule.tools.delete-heartbeat"
            | "schedule.tools.update"
            | "schedule.tools.delete"
    )
}

pub(super) fn mcp_kind(action: &str) -> Option<&'static str> {
    Some(match action {
        "schedule.tools.list" => "schedule/list",
        "schedule.tools.inspect" => "schedule/inspect",
        "schedule.tools.logs" => "schedule/logs",
        "schedule.tools.pause" => "schedule/pause",
        "schedule.tools.resume" => "schedule/resume",
        "schedule.tools.delete" => "schedule/delete",
        "schedule.tools.run-once" => "schedule/run-once",
        "schedule.tools.create" => "schedule/create",
        "schedule.tools.update" => "schedule/update",
        "schedule.tools.create-heartbeat" => "heartbeat/create",
        "schedule.tools.update-heartbeat" => "heartbeat/update",
        "schedule.tools.delete-heartbeat" => "heartbeat/delete",
        _ => return None,
    })
}

fn is_new_agent(schedule: &Schedule) -> bool {
    matches!(
        schedule.spec.target,
        Target::Workspace { .. } | Target::WorkspaceAgent { .. }
    )
}

fn require_new_agent(schedule: &Schedule) -> Result<()> {
    ensure!(is_new_agent(schedule), "unknown schedule ID");
    Ok(())
}

pub(super) async fn mcp(
    h: &Arc<Host>,
    principal: &access::Principal,
    kind: &str,
    args: &Value,
    key: String,
) -> Result<Value> {
    let object = args
        .as_object()
        .context("expected schedule tool arguments")?;
    let allowed = match kind {
        "schedule/list" => &[][..],
        "heartbeat/create" => &[
            "prompt",
            "cron",
            "timezone",
            "name",
            "maxRuns",
            "expiresIn",
            "workspaceId",
            "callerAgentId",
        ][..],
        "heartbeat/update" => &[
            "scheduleId",
            "workspaceId",
            "callerAgentId",
            "cron",
            "timezone",
        ][..],
        "heartbeat/delete" => &["scheduleId", "workspaceId", "callerAgentId"][..],
        "schedule/create" => &[
            "prompt",
            "cron",
            "timezone",
            "name",
            "provider",
            "cwd",
            "isolation",
            "archiveOnFinish",
            "maxRuns",
            "expiresIn",
            "workspaceId",
            "callerAgentId",
        ][..],
        "schedule/update" => &[
            "scheduleId",
            "prompt",
            "cron",
            "timezone",
            "name",
            "every",
            "provider",
            "model",
            "mode",
            "cwd",
            "isolation",
            "archiveOnFinish",
            "maxRuns",
            "expiresIn",
            "clearExpires",
            "workspaceId",
            "callerAgentId",
        ][..],
        "schedule/delete" => &["scheduleId", "workspaceId", "callerAgentId"][..],
        _ => &["scheduleId"][..],
    };
    for (key, value) in object {
        ensure!(
            allowed.contains(&key.as_str()),
            "unsupported schedule argument"
        );
        if kind == "schedule/update"
            && matches!(key.as_str(), "name" | "model" | "mode" | "maxRuns")
            && value.is_null()
        {
            continue;
        }
        let max = match key.as_str() {
            "scheduleId" | "workspaceId" | "callerAgentId" => 256,
            "prompt" => 32 * 1024,
            "cron" | "timezone" | "name" => 128,
            "provider" => 513,
            "cwd" => 4096,
            "expiresIn" | "every" => 64,
            "model" | "mode" => 256,
            "clearExpires" => {
                ensure!(value.is_boolean(), "invalid expiry clearing flag");
                continue;
            }
            "archiveOnFinish" => {
                ensure!(value.is_boolean(), "invalid archiveOnFinish");
                continue;
            }
            "isolation" => {
                worktree_option(args, false)?;
                continue;
            }
            "maxRuns" => {
                ensure!(
                    value.as_u64().is_some_and(|n| (1..=1_000_000).contains(&n)),
                    "invalid run limit"
                );
                continue;
            }
            _ => anyhow::bail!("unsupported schedule argument"),
        };
        // The caller has already authorized these exact arguments. Do not
        // rewrite a resource ID or destination after the policy check.
        let optional_cadence =
            kind == "schedule/update" && matches!(key.as_str(), "cron" | "every");
        ensure!(
            value.as_str().is_some_and(|s| s.len() <= max
                && !s.contains('\0')
                && (s == s.trim() || (optional_cadence && s.trim().is_empty()))
                && (key == "name" || optional_cadence || !s.is_empty())),
            "invalid schedule text argument"
        );
    }
    if kind != "schedule/update" {
        ensure!(
            args.get("timezone").is_none() || args.get("cron").is_some(),
            "timezone can only be used with cron"
        );
    }
    if matches!(
        kind,
        "heartbeat/create" | "heartbeat/update" | "heartbeat/delete"
    ) {
        return heartbeat(h, principal, kind, args, key).await;
    }
    if matches!(kind, "schedule/update" | "schedule/delete") {
        return change_new_agent(h, principal, kind, args, key, true).await;
    }
    let mut input = args.clone();
    input["requestId"] = json!(key);
    if !matches!(kind, "schedule/list" | "schedule/create") {
        string(&input, "scheduleId")?;
    }
    let mut reply = perform(h, principal, &input, kind, true).await?;
    Ok(match kind {
        "schedule/list" => json!({"schedules":reply["schedules"].take()}),
        "schedule/logs" => json!({"runs":reply["runs"].take()}),
        "schedule/pause" | "schedule/resume" => reply,
        _ => reply["schedule"].take(),
    })
}

async fn change_new_agent(
    h: &Host,
    principal: &access::Principal,
    kind: &str,
    args: &Value,
    key: String,
    mcp: bool,
) -> Result<Value> {
    let id = string(args, "scheduleId")?;
    let (mut store, schedule) = {
        let home = h.home.clone();
        let id = id.clone();
        tokio::task::spawn_blocking(move || -> Result<_> {
            let store = Schedules::open(&home)?;
            let schedule = store.get(&id)?;
            require_new_agent(&schedule)?;
            Ok((store, schedule))
        })
        .await??
    };

    let (source_id, provider, model, mode_id, thinking, title, archive_on_finish, worktree) =
        match &schedule.spec.target {
            Target::Workspace {
                id,
                provider,
                model,
            } => (id, provider, model, None, None, None, None, false),
            Target::WorkspaceAgent {
                id,
                provider,
                model,
                mode_id,
                thinking_option_id,
                title,
                archive_on_finish,
                worktree,
            } => (
                id,
                provider,
                model,
                mode_id.clone(),
                thinking_option_id.clone(),
                title.clone(),
                *archive_on_finish,
                *worktree,
            ),
            Target::Agent { .. } | Target::Experiment { .. } | Target::Swarm { .. } => {
                unreachable!("checked schedule target")
            }
        };
    let source_id = source_id.clone();
    let worktree = worktree_option(args, worktree)?;
    let deleting = kind == "schedule/delete";
    let caller_id = args["callerAgentId"].as_str().map(str::to_owned);
    let launch_id = args["workspaceId"].as_str().map(str::to_owned);
    let cwd = args["cwd"].as_str().map(str::to_owned);
    let (source, destination, caller) =
        h.db.call(move |db| {
            let source = db.workspace(&source_id)?;
            let caller = caller_id.as_deref().map(|id| db.agent(id)).transpose()?;
            if let Some(caller) = &caller {
                ensure!(
                    !caller.archived && caller.workspace_id == source.id,
                    "caller is outside the schedule workspace"
                );
            }
            if let Some(id) = &launch_id {
                ensure!(*id == source.id, "schedule is outside the launch workspace");
            }
            let destination = match cwd {
                None => source.clone(),
                Some(cwd) if cwd == source.cwd => source.clone(),
                Some(cwd) => {
                    ensure!(
                        launch_id.is_none() && caller.is_none(),
                        "target is outside the launch workspace"
                    );
                    db.schedule_source(&cwd)?
                }
            };
            if !deleting {
                validate_source(db, &destination, worktree)?;
            }
            Ok((source, destination, caller))
        })
        .await?;

    if let Some(caller) = &caller {
        principal.check(
            h.policy.as_ref(),
            "agent.get",
            &json!({"id":caller.id,"workspaceId":source.id}),
        )?;
    }
    let workspace_scope = |w: &Workspace| json!({"scheduleId":id,"workspaceId":w.id,"cwd":w.cwd,"callerAgentId":args["callerAgentId"]});
    let source_scope = workspace_scope(&source);
    if kind == "schedule/delete" {
        principal.check(h.policy.as_ref(), kind, &source_scope)?;
        return tokio::task::spawn_blocking(move || {
            store.remove_new_agent(&id, &schedule.spec)?;
            Ok(json!({"success":true}))
        })
        .await?;
    }

    let mut spec = schedule.spec.clone();
    if let Some(name) = args.get("name") {
        spec.name = name.as_str().unwrap_or_default().into();
    }
    if let Some(prompt) = args["prompt"].as_str() {
        spec.prompt = prompt.to_owned();
    }
    let trigger = if mcp {
        mcp_cadence_update(args, &spec.trigger)?
    } else {
        args.get("cadence").map(cadence).transpose()?
    };
    let cadence_changed = trigger.is_some();
    if let Some(trigger) = trigger {
        spec.trigger = trigger;
    }
    let now = Utc::now().timestamp();
    let expires_after = if let Some(expiry) = args.get("expiresAt") {
        Some(
            expiry
                .as_str()
                .map(|s| DateTime::parse_from_rfc3339(s).map(|value| value.timestamp() - now))
                .transpose()?,
        )
    } else {
        match (args["expiresIn"].as_str(), args["clearExpires"] == true) {
            (Some(_), true) => anyhow::bail!("specify at most one of expiresIn or clearExpires"),
            (Some(value), false) => Some(Some(expiry_seconds(value)?)),
            (None, true) => Some(None),
            (None, false) => None,
        }
    };
    let max_runs = args
        .get("maxRuns")
        .map(|value| value.as_u64().map(u32::try_from).transpose())
        .transpose()?;
    ensure!(
        expires_after.is_some()
            || max_runs.is_some()
            || cadence_changed
            || [
                "name",
                "prompt",
                "provider",
                "model",
                "mode",
                "thinkingOptionId",
                "cwd",
                "isolation",
                "archiveOnFinish"
            ]
            .iter()
            .any(|key| args.get(*key).is_some()),
        "no schedule changes supplied"
    );

    let (provider, model) = update_provider_model(args, provider, model.clone())?;
    let mode_id = args
        .get("mode")
        .map(|value| value.as_str().map(str::to_owned))
        .unwrap_or(mode_id);
    let thinking = match args.get("thinkingOptionId") {
        Some(value) => crate::agent_config::choice(value)?,
        None => thinking,
    };
    if destination.id != source.id
        || [
            "provider",
            "model",
            "mode",
            "thinkingOptionId",
            "archiveOnFinish",
            "isolation",
        ]
        .iter()
        .any(|key| args.get(*key).is_some())
    {
        spec.target = Target::WorkspaceAgent {
            id: destination.id.clone(),
            provider: provider.clone(),
            model: model.clone(),
            mode_id: mode_id.clone(),
            thinking_option_id: thinking.clone(),
            title,
            worktree,
            archive_on_finish: args["archiveOnFinish"]
                .as_bool()
                .or(archive_on_finish)
                .or_else(|| args.get("isolation").map(|_| false)),
        };
    }

    let cfg = h.config.read().await;
    let effective_mode = |provider: &str, mode: Option<String>| {
        mode.or_else(|| {
            cfg.providers
                .get(provider)
                .and_then(|p| p.default_mode_id.clone())
        })
    };
    let mode = effective_mode(&provider, mode_id.clone());
    if let Some(caller) = &caller {
        let caller_mode = effective_mode(&caller.provider, caller.mode_id.clone());
        ensure!(
            caller.provider_options.get("plan_mode") != Some(&Value::Bool(true)),
            "cannot schedule agent launches from planning mode"
        );
        if caller.provider == provider {
            ensure!(
                mode == caller_mode,
                "agent caller cannot schedule a different mode"
            );
        } else {
            let context = crate::dispatch::workspace_context(destination.cwd.clone().into());
            ensure!(
                caller_mode.is_none()
                    && mode.is_none()
                    && cfg.catalog.cached_modes(&provider, &context).is_empty(),
                "scheduled mode permissions could not be verified for a different provider"
            );
        }
    }
    let mut launch = cfg.catalog.launch(
        &provider,
        &destination.cwd,
        "",
        &pilsner_catalog::LaunchOptions {
            model,
            mode_id,
            ..Default::default()
        },
    )?;
    drop(cfg);
    launch.select_thinking(thinking)?;
    let (_, mut launch_args) = spec.request();
    launch_args["cwd"] = json!(destination.cwd);
    launch_args["model"] = json!(launch.model);
    launch_args["modeId"] = json!(mode);
    launch_args["callerAgentId"] = args["callerAgentId"].clone();
    let mut authorization = args.clone();
    // Preserve the limit and cadence fields for schedule policy; replace launch
    // fields with the resolved workspace and effective provider settings.
    authorization
        .as_object_mut()
        .context("expected schedule tool arguments")?
        .extend(
            launch_args
                .as_object()
                .context("expected launch arguments")?
                .clone(),
        );
    authorization["sourceWorkspaceId"] = json!(source.id);
    if source.id != destination.id {
        principal.check(h.policy.as_ref(), kind, &source_scope)?;
    }
    principal.check(h.policy.as_ref(), kind, &authorization)?;
    principal.check(h.policy.as_ref(), "agent.create", &launch_args)?;

    let directories = HashMap::from([(source.id, source.cwd), (destination.id, destination.cwd)]);
    let patch = NewAgentEdit {
        original: schedule.spec,
        spec,
        max_runs,
        expires_after,
        request: args.clone(),
    };
    tokio::task::spawn_blocking(move || {
        let job = store.edit_new_agent(&id, patch, now, &key)?;
        project(&store, job, &directories, true, now, mcp)
    })
    .await?
}

fn mcp_cadence_update(args: &Value, current: &Trigger) -> Result<Option<Trigger>> {
    let optional_text = |key: &str| args[key].as_str().map(str::trim).filter(|s| !s.is_empty());
    let cron = optional_text("cron");
    let every = optional_text("every");
    ensure!(
        cron.is_none() || every.is_none(),
        "Specify at most one of every or cron"
    );
    ensure!(
        args.get("timezone").is_none() || cron.is_some(),
        "timezone can only be used with cron"
    );
    let expression = match (every, cron) {
        (Some(interval), _) => interval_cron(interval)?,
        (None, Some(cron)) => cron.to_owned(),
        (None, None) => return Ok(None),
    };
    let timezone = args["timezone"].as_str().or(match current {
        Trigger::ZonedCron { timezone, .. } => Some(timezone.as_str()),
        _ => None,
    });
    Ok(Some(match timezone {
        Some(timezone) => Trigger::ZonedCron {
            expression,
            timezone: timezone.into(),
        },
        None => Trigger::Cron { expression },
    }))
}

#[cfg(test)]
#[path = "schedule_intervals_tests.rs"]
mod schedule_intervals_tests;

fn update_provider_model(
    args: &Value,
    old_provider: &str,
    old_model: Option<String>,
) -> Result<(String, Option<String>)> {
    let model = args
        .get("model")
        .map(|value| value.as_str().map(str::to_owned));
    let provider = args["provider"].as_str().unwrap_or(old_provider);
    if args.get("provider").is_some()
        && let Some((provider, embedded)) = provider.split_once('/')
    {
        let (provider, embedded) = (provider.trim(), embedded.trim());
        ensure!(
            !provider.is_empty() && !embedded.is_empty(),
            "invalid provider/model pair"
        );
        ensure!(
            model
                .as_ref()
                .is_none_or(|m| m.as_deref() == Some(embedded)),
            "conflicting model values"
        );
        Ok((provider.into(), Some(embedded.into())))
    } else {
        Ok((provider.into(), model.unwrap_or(old_model)))
    }
}

async fn heartbeat(
    h: &Host,
    principal: &access::Principal,
    kind: &str,
    args: &Value,
    key: String,
) -> Result<Value> {
    ensure!(
        matches!(
            principal.origin,
            access::Origin::Local | access::Origin::ManagedLocal | access::Origin::RecoveryLocal
        ),
        "local heartbeat tool session required"
    );
    let caller =
        string(args, "callerAgentId").context("heartbeat requires an agent-scoped session")?;
    let target_guard = h.agent_target_edits.clone().lock_owned().await;
    let workspace = string(args, "workspaceId").context("heartbeat requires a launch workspace")?;
    let id = caller.clone();
    let workspace_id = workspace.clone();
    h.db.call(move |db| {
        // The launch description must name the actual agent and workspace, never a prefix.
        let agent = db.agent(&id).context("unknown launch agent")?;
        ensure!(
            agent.workspace_id == workspace_id,
            "launch agent is outside the launch workspace"
        );
        db.queue_revision(&id)?;
        Ok(())
    })
    .await?;
    let scope =
        json!({"id":caller,"agentId":caller,"callerAgentId":caller,"workspaceId":workspace});
    principal.check(h.policy.as_ref(), "agent.get", &scope)?;
    let home = h.home.clone();
    if kind == "heartbeat/delete" {
        let id = string(args, "scheduleId")?;
        let mut scope = scope;
        scope["scheduleId"] = json!(id);
        principal.check(h.policy.as_ref(), "schedule/delete", &scope)?;
        return tokio::task::spawn_blocking(move || {
            Schedules::open(&home)?.remove_heartbeat(&id, &caller)?;
            Ok(json!({"success":true}))
        })
        .await?;
    }
    // Confirm the exact stored caller can be represented on the schedule wire.
    guid(&caller)?;
    if kind == "heartbeat/update" {
        let id = string(args, "scheduleId")?;
        let trigger = mcp_cron(args)?;
        let mut authorization = args.clone();
        authorization["agentId"] = json!(caller);
        authorization["target"] = json!({"type":"agent","agentId":caller});
        principal.check(h.policy.as_ref(), "schedule/update", &authorization)?;
        let actor = principal.clone();
        let policy = h.policy.clone();
        return tokio::task::spawn_blocking(move || {
            let mut store = Schedules::open(&home)?;
            let original = store.get(&id)?;
            ensure!(
                matches!(&original.spec.target, Target::Agent {id} if id == &caller),
                "unknown heartbeat ID"
            );
            let mut delivery = scope;
            delivery["prompt"] = json!(original.spec.prompt);
            actor.check(policy.as_ref(), "agent.send", &delivery)?;
            let now = Utc::now().timestamp();
            let schedule = store.edit_heartbeat_cadence(
                &id,
                &caller,
                trigger,
                now,
                &key,
                &original.spec.prompt,
            )?;
            heartbeat_summary(&store, schedule, now)
        })
        .await?;
    }
    let spec = Spec {
        name: args["name"].as_str().unwrap_or_default().into(),
        trigger: mcp_cron(args)?,
        target: Target::Agent { id: caller.clone() },
        prompt: string(args, "prompt")?,
    };
    let max_runs = args["maxRuns"].as_u64().map(u32::try_from).transpose()?;
    let expires_after = args["expiresIn"].as_str().map(expiry_seconds).transpose()?;
    let mut authorization = args.clone();
    authorization["agentId"] = json!(caller);
    authorization["target"] = json!({"type":"agent","agentId":caller});
    principal.check(h.policy.as_ref(), "schedule/create", &authorization)?;
    let mut send_scope = scope;
    send_scope["prompt"] = json!(spec.prompt);
    principal.check(h.policy.as_ref(), "agent.send", &send_scope)?;
    tokio::task::spawn_blocking(move || {
        let _target_guard = target_guard;
        let now = Utc::now().timestamp();
        let mut store = Schedules::open(&home)?;
        let schedule = store.create_heartbeat(spec, now, max_runs, expires_after, &key)?;
        heartbeat_summary(&store, schedule, now)
    })
    .await?
}

fn heartbeat_summary(store: &Schedules, schedule: Schedule, now: i64) -> Result<Value> {
    let has_timezone = matches!(schedule.spec.trigger, Trigger::ZonedCron { .. });
    let mut summary = project(store, schedule, &HashMap::new(), false, now, true)?;
    if !has_timezone && let Some(cadence) = summary["cadence"].as_object_mut() {
        cadence.remove("timezone");
    }
    Ok(summary)
}

fn mcp_cron(input: &Value) -> Result<Trigger> {
    let expression = string(input, "cron")?;
    Ok(match input["timezone"].as_str() {
        Some(timezone) => Trigger::ZonedCron {
            expression,
            timezone: timezone.to_owned(),
        },
        None => Trigger::Cron { expression },
    })
}

async fn create_mcp_spec(h: &Host, input: &Value) -> Result<Spec> {
    let worktree = worktree_option(input, false)?;
    let archive_on_finish = input["archiveOnFinish"].as_bool().unwrap_or(true);
    let prompt = string(input, "prompt")?;
    let trigger = mcp_cron(input)?;
    let opt = |key: &str| input[key].as_str().map(str::to_owned);
    let cwd = opt("cwd");
    let launch_workspace = opt("workspaceId");
    let caller_id = opt("callerAgentId");
    let (workspace, caller) =
        h.db.call(move |db| {
            let caller = caller_id.as_deref().map(|id| db.agent(id)).transpose()?;
            if let Some(agent) = &caller {
                ensure!(
                    !agent.archived
                        && launch_workspace
                            .as_ref()
                            .is_none_or(|w| w == &agent.workspace_id),
                    "caller agent does not belong to the launch workspace"
                );
            }
            let default_workspace =
                launch_workspace.or_else(|| caller.as_ref().map(|a| a.workspace_id.clone()));
            let launch = default_workspace
                .as_deref()
                .map(|id| db.workspace(id))
                .transpose()?;
            ensure!(
                launch.as_ref().is_none_or(|w| !w.archived),
                "launch workspace is archived"
            );
            let workspace = match (cwd, launch) {
                (None, Some(w)) => w,
                (None, None) => anyhow::bail!("cwd is required without a launch workspace"),
                (Some(cwd), Some(w)) if cwd == w.cwd => w,
                (Some(cwd), _) => db.schedule_source(&cwd)?,
            };
            validate_source(db, &workspace, worktree)?;
            Ok((workspace.id, caller))
        })
        .await?;
    let (provider, model) = match opt("provider") {
        Some(value) => match value.split_once('/') {
            Some((provider, model)) => {
                let model = model.trim();
                ensure!(!model.is_empty(), "invalid provider model");
                (provider.trim().to_owned(), Some(model.to_owned()))
            }
            None => (value, None),
        },
        None => {
            let agent = caller
                .as_ref()
                .context("provider is required without a launch agent")?;
            (agent.provider.clone(), agent.model.clone())
        }
    };
    ensure!(
        h.config.read().await.catalog.enabled(&provider),
        "unknown or disabled provider"
    );
    let thinking_option_id = caller.as_ref().and_then(|a| a.thinking_option_id.clone());
    let mode_id = caller
        .filter(|a| a.provider == provider)
        .and_then(|a| a.mode_id);
    Ok(Spec {
        name: input["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("Scheduled task")
            .to_owned(),
        trigger,
        target: Target::WorkspaceAgent {
            id: workspace,
            provider,
            model,
            mode_id,
            thinking_option_id,
            title: None,
            worktree,
            archive_on_finish: Some(archive_on_finish),
        },
        prompt,
    })
}

fn expiry_seconds(mut input: &str) -> Result<i64> {
    ensure!(input.len() <= 64, "expiry duration too long");
    let mut seconds = 0_i64;
    let bare_seconds = input.bytes().all(|byte| byte.is_ascii_digit());
    while !input.is_empty() {
        let digits = input.bytes().take_while(u8::is_ascii_digit).count();
        let (number, rest) = input.split_at(digits);
        let number: i64 = number.parse().context("invalid expiry duration")?;
        let multiplier = match rest.as_bytes().first() {
            Some(b's') => 1,
            None if bare_seconds => 1,
            Some(b'm') => 60,
            Some(b'h') => 3600,
            Some(b'd') => 86400,
            _ => anyhow::bail!("invalid expiry duration; use seconds, s, m, h or d"),
        };
        seconds = number
            .checked_mul(multiplier)
            .and_then(|part| seconds.checked_add(part))
            .context("expiry duration too large")?;
        input = rest.get(1..).unwrap_or_default();
    }
    ensure!(seconds > 0, "expiry must be positive");
    Ok(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{AccessPolicy, Origin};
    use crate::daemon_fixture::DaemonFixture;
    use pilsner_client::{Auth, Client};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct SchedulePolicy(AtomicBool);

    impl AccessPolicy for SchedulePolicy {
        fn authorize(
            &self,
            origin: Origin,
            _: Option<&str>,
            method: &str,
            args: &Value,
        ) -> Result<()> {
            ensure!(origin == Origin::Local, "expected a local principal");
            ensure!(
                !method.starts_with("schedule.tools."),
                "unmapped schedule alias"
            );
            if method == "schedule/run-once" {
                ensure!(
                    args["scheduleId"].is_string() || args["workspaceId"].is_string(),
                    "missing schedule authorization scope"
                );
                ensure!(self.0.load(Ordering::SeqCst), "schedule policy denied");
            }
            if matches!(method, "schedule/update" | "schedule/delete") {
                ensure!(
                    args["scheduleId"].is_string()
                        && args["workspaceId"].is_string()
                        && args["cwd"].is_string(),
                    "missing canonical schedule scope"
                );
                if method == "schedule/update" {
                    ensure!(args["model"] == "fixture/real", "missing resolved model");
                } else {
                    anyhow::bail!("resolved schedule removal denied");
                }
            }
            if method == "agent.create" {
                ensure!(
                    args["workspaceId"].is_string(),
                    "missing resolved workspace"
                );
                if args["prompt"] == "proposed schedule prompt" {
                    ensure!(args["model"] == "fixture/real", "missing resolved model");
                }
                anyhow::bail!("agent creation policy denied");
            }
            Ok(())
        }
    }

    struct HeartbeatPolicy {
        deny_send: AtomicBool,
        deny_update: AtomicBool,
        deny_delete: AtomicBool,
    }

    impl AccessPolicy for HeartbeatPolicy {
        fn authorize(&self, _: Origin, _: Option<&str>, method: &str, args: &Value) -> Result<()> {
            ensure!(
                !method.starts_with("schedule.tools."),
                "unmapped schedule alias"
            );
            if matches!(
                method,
                "schedule/create" | "schedule/update" | "schedule/delete" | "agent.send"
            ) {
                ensure!(
                    args["agentId"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("agt_"))
                        && args["workspaceId"].is_string(),
                    "missing resolved heartbeat scope"
                );
            }
            match method {
                "schedule/update" if self.deny_update.load(Ordering::SeqCst) => {
                    anyhow::bail!("heartbeat edit denied");
                }
                "agent.send" if self.deny_send.load(Ordering::SeqCst) => {
                    anyhow::bail!("heartbeat prompt delivery denied");
                }
                "schedule/delete" if self.deny_delete.load(Ordering::SeqCst) => {
                    anyhow::bail!("heartbeat removal denied");
                }
                _ => Ok(()),
            }
        }
    }

    #[tokio::test]
    async fn mcp_heartbeat_checks_resolved_policy_before_write() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        crate::init_home(&home)?;
        std::fs::write(
            home.join("config.json"),
            json!({"providers":{"codex":{"command":temp.path().join("unused-fixture")}}})
                .to_string(),
        )?;
        let policy = Arc::new(HeartbeatPolicy {
            deny_send: AtomicBool::new(true),
            deny_update: AtomicBool::new(true),
            deny_delete: AtomicBool::new(true),
        });
        let daemon = DaemonFixture::start(
            &home,
            crate::serve_with_policy(
                home.clone(),
                Some("127.0.0.1:0".into()),
                None,
                policy.clone(),
            ),
        )
        .await?;
        let endpoint = &daemon.endpoint;
        let token = std::fs::read_to_string(home.join("runtime/local-credential"))?;
        let mut client =
            Client::connect(&format!("ws://{}/ws", endpoint.listen), Auth::Local(token))
                .await
                .context("connect heartbeat fixture client")?;
        let checkout = temp.path().join("checkout");
        std::fs::create_dir(&checkout)?;
        let workspace = client
            .request("workspace.create", json!({"cwd":checkout}))
            .await
            .context("create heartbeat fixture workspace")?;
        let agent = client
            .request(
                "agent.create",
                json!({"workspaceId":workspace["id"],"provider":"codex"}),
            )
            .await
            .context("create heartbeat fixture agent")?;
        let create = json!({"workspaceId":workspace["id"],"callerAgentId":agent["id"],
            "prompt":"fixture heartbeat","cron":"0 0 1 1 *"});
        let rejected = client
            .request_keyed("schedule.tools.create-heartbeat", create.clone(), "fixture")
            .await
            .unwrap_err();
        assert!(
            rejected
                .to_string()
                .contains("heartbeat prompt delivery denied"),
            "{rejected}"
        );
        assert!(Schedules::open(&home)?.list()?.is_empty());

        policy.deny_send.store(false, Ordering::SeqCst);
        let job = client
            .request_keyed("schedule.tools.create-heartbeat", create, "fixture")
            .await
            .context("create allowed heartbeat")?;
        let delete = json!({"workspaceId":workspace["id"],"callerAgentId":agent["id"],
            "scheduleId":job["id"]});
        let mut update = delete.clone();
        update["cron"] = json!("30 9 * * MON");
        let edit = "schedule.tools.update-heartbeat";
        let denied = client
            .request_keyed(edit, update.clone(), "edit")
            .await
            .unwrap_err();
        assert!(
            denied.to_string().contains("heartbeat edit denied"),
            "{denied}"
        );
        policy.deny_update.store(false, Ordering::SeqCst);
        policy.deny_send.store(true, Ordering::SeqCst);
        let denied = client
            .request_keyed(edit, update.clone(), "edit")
            .await
            .unwrap_err();
        assert!(
            denied
                .to_string()
                .contains("heartbeat prompt delivery denied"),
            "{denied}"
        );
        assert_eq!(
            Schedules::open(&home)?.list()?[0].spec.trigger,
            Trigger::Cron {
                expression: "0 0 1 1 *".into()
            }
        );
        policy.deny_send.store(false, Ordering::SeqCst);
        let updated = client.request_keyed(edit, update, "edit").await?;
        assert_eq!(updated["cadence"]["expression"], "30 9 * * MON");
        let rejected = client
            .request("schedule.tools.delete-heartbeat", delete.clone())
            .await
            .unwrap_err();
        assert!(
            rejected.to_string().contains("heartbeat removal denied"),
            "{rejected}"
        );
        assert_eq!(Schedules::open(&home)?.list()?.len(), 1);

        policy.deny_delete.store(false, Ordering::SeqCst);
        assert_eq!(
            client
                .request("schedule.tools.delete-heartbeat", delete)
                .await
                .context("delete allowed heartbeat")?,
            json!({"success":true})
        );
        assert!(Schedules::open(&home)?.list()?.is_empty());

        daemon.stop(&mut client).await
    }

    #[tokio::test]
    async fn mcp_run_checks_schedule_and_agent_policy_and_keeps_the_receipt() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        crate::init_home(&home)?;
        std::fs::write(
            home.join("config.json"),
            json!({"providers":{"codex":{
                "command":temp.path().join("unused-fixture"),
                "models":[{"id":"fixture/real","aliases":["friendly"]}]
            }}})
            .to_string(),
        )?;
        let policy = Arc::new(SchedulePolicy(AtomicBool::new(false)));
        let listen = Some("127.0.0.1:0".to_owned());
        let daemon = DaemonFixture::start(
            &home,
            crate::serve_with_policy(home.clone(), listen, None, policy.clone()),
        )
        .await?;
        let endpoint = &daemon.endpoint;
        let token = std::fs::read_to_string(home.join("runtime/local-credential"))?;
        let mut client =
            Client::connect(&format!("ws://{}/ws", endpoint.listen), Auth::Local(token)).await?;
        let checkout = temp.path().join("checkout");
        std::fs::create_dir(&checkout)?;
        let workspace = client
            .request("workspace.create", json!({"cwd":checkout}))
            .await?;
        let id = workspace["id"].as_str().context("missing workspace id")?;
        let schedule = Schedules::open(&home)?.add(
            Spec {
                name: "policy fixture".into(),
                target: Target::Workspace {
                    id: id.into(),
                    provider: "codex".into(),
                    model: None,
                },
                prompt: "denied operation".into(),
                trigger: Trigger::Cron {
                    expression: "0 0 1 1 *".into(),
                },
            },
            false,
            Utc::now().timestamp(),
        )?;
        let args = json!({"scheduleId":schedule.id});
        let edit = client
            .request_keyed(
                "schedule.tools.update",
                json!({
                    "scheduleId":schedule.id, "workspaceId":id,
                    "provider":"codex/friendly", "prompt":"proposed schedule prompt",
                }),
                "edit",
            )
            .await
            .unwrap_err();
        assert!(
            edit.to_string().contains("agent creation policy denied"),
            "{edit}"
        );
        let removal = client
            .request("schedule.tools.delete", args.clone())
            .await
            .unwrap_err();
        assert!(
            removal
                .to_string()
                .contains("resolved schedule removal denied"),
            "{removal}"
        );
        assert_eq!(
            Schedules::open(&home)?.get(&schedule.id)?.spec,
            schedule.spec
        );

        let rpc = "schedule.tools.run-once";
        let blocked = client
            .request_keyed(rpc, args.clone(), "fixture")
            .await
            .unwrap_err();
        assert!(
            blocked.to_string().contains("schedule policy denied"),
            "{blocked}"
        );
        assert!(Schedules::open(&home)?.runs(&schedule.id)?.is_empty());

        policy.0.store(true, Ordering::SeqCst);
        let untrimmed = json!({"scheduleId":format!(" {} ", schedule.id)});
        assert!(
            client
                .request_keyed(rpc, untrimmed, "fixture")
                .await
                .unwrap_err()
                .to_string()
                .contains("invalid schedule text argument")
        );
        assert!(Schedules::open(&home)?.runs(&schedule.id)?.is_empty());

        let blocked = client
            .request_keyed(rpc, args.clone(), "fixture")
            .await
            .unwrap_err();
        assert!(
            blocked.to_string().contains("agent creation policy denied"),
            "{blocked}"
        );
        let result = client.request_keyed(rpc, args, "fixture").await?;
        assert_eq!(result["runs"].as_array().map(Vec::len), Some(1));
        assert_eq!(result["runs"][0]["status"], "failed");
        assert_eq!(result["runs"][0]["agentId"], Value::Null);
        assert_eq!(client.request("agent.list", json!({})).await?, json!([]));

        daemon.stop(&mut client).await
    }
}
