//! Resolve lifecycle selections on the host before changing durable state.
use super::*;
use crate::access::Principal;
use pilsner_storage::Agent;
use serde::Deserialize;
use std::path::Path;

pub(super) fn handles(action: &str) -> bool {
    matches!(action, "agent.lifecycle.stop" | "agent.lifecycle.archive")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    agent: Option<String>,
    workspace: Option<String>,
    args: Selection,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Selection {
    id: Option<String>,
    cwd: Option<String>,
    #[serde(default)]
    all: bool,
    #[serde(default)]
    force: bool,
    // The original exact-ID stop also holds an idle agent's pending queue.
    #[serde(default)]
    hold_idle: bool,
}

pub(super) async fn detach(h: &Host, actor: &Principal, request: &Value) -> Result<()> {
    let id = dispatch::string(request, "agentId")?;
    ensure!(valid_id(&id), "invalid agent ID");
    let actor = actor.clone();
    let policy = h.policy.clone();
    let (agent, changed) =
        h.db.call(move |db| {
            let target = db.agent(&id).context("Agent not found")?;
            let scope = policy_scope(&target);
            actor.check(policy.as_ref(), "agent.get", &scope)?;
            actor.check(policy.as_ref(), "agent.detach.request", &scope)?;
            db.detach_agent_parent(&id)
        })
        .await?;
    if changed {
        let _ = h
            .events
            .send(json!({"agentId":agent.id,"kind":"agent_detached"}));
        let _ = h
            .events
            .send(json!({"workspaceChanged":agent.workspace_id,"archiveChanged":"agents"}));
    }
    Ok(())
}

fn busy(agent: &Agent) -> bool {
    matches!(agent.status.as_str(), "running" | "initializing")
}

fn policy_scope(agent: &Agent) -> Value {
    json!({"id":agent.id,"agentId":agent.id,"workspaceId":agent.workspace_id})
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.len() <= 256
        && !value.chars().any(char::is_control)
}

fn authorize(
    db: &Store,
    policy: &dyn access::AccessPolicy,
    actor: &Principal,
    agent: &Agent,
    workspace: Option<&str>,
    archive: bool,
    force: bool,
) -> Result<()> {
    ensure!(
        workspace.is_none_or(|id| agent.workspace_id == id)
            && !db.workspace(&agent.workspace_id)?.archived,
        "agent is outside the active workspace scope"
    );
    let scope = policy_scope(agent);
    actor.check(policy, "agent.get", &scope)?;
    actor.check(
        policy,
        if archive {
            "agent.archive"
        } else {
            "agent.stop"
        },
        &scope,
    )?;
    if archive {
        ensure!(!agent.archived, "agent is already archived");
        ensure!(
            db.uncertain_rewind(&agent.id)?.is_none(),
            "conversation rewind unresolved"
        );
        if busy(agent) {
            ensure!(force, "agent is running; stop it first or use --force");
            actor.check(policy, "agent.stop", &scope)?;
        }
    }
    Ok(())
}

impl Host {
    pub(super) async fn agent_lifecycle(
        &self,
        actor: &Principal,
        action: &str,
        request: Value,
    ) -> Result<Value> {
        let archive = action == "agent.lifecycle.archive";
        let Request {
            agent,
            workspace,
            args,
        } = serde_json::from_value(request)?;
        let Selection {
            id,
            cwd,
            all,
            force,
            hold_idle,
        } = args;
        ensure!(
            [id.as_deref(), agent.as_deref(), workspace.as_deref()]
                .into_iter()
                .flatten()
                .all(valid_id)
                && cwd.as_ref().is_none_or(|path| path.len() <= 4096
                    && Path::new(path).is_absolute()
                    && !path.chars().any(char::is_control)),
            "invalid agent lifecycle selection"
        );
        ensure!(
            usize::from(id.is_some()) + usize::from(cwd.is_some()) + usize::from(all) == 1
                && (!archive || id.is_some())
                && (!force || archive)
                && (!hold_idle || (!archive && id.is_some())),
            "select one agent or one stop filter"
        );
        let selected_id = id.is_some();
        let actor_lookup = actor.clone();
        let policy = self.policy.clone();
        let (targets, workspace) = self.db.call(move |db| {
            let workspace = if let Some(caller) = agent {
                let caller = db.agent(&caller).context("unknown launch agent")?;
                ensure!(!caller.archived, "launch agent is archived");
                ensure!(workspace.as_ref().is_none_or(|id| id == &caller.workspace_id),
                    "launch agent is outside the inherited workspace");
                actor_lookup.check(policy.as_ref(), "agent.get", &policy_scope(&caller))?;
                Some(caller.workspace_id)
            } else {
                workspace
            };
            if let Some(workspace) = &workspace {
                ensure!(!db.workspace(workspace)?.archived, "launch workspace is archived");
            }
            let targets = if let Some(id) = id {
                vec![db.agent(&db.resolve_tool_agent(&id, workspace.as_deref())?)?]
            } else {
                let mut query = json!({"scope":"active","filter":{"statuses":["running","initializing"]},"page":{"limit":200}});
                if let Some(workspace) = &workspace {
                    query["filter"]["workspaceId"] = json!(workspace);
                }
                if let Some(cwd) = &cwd {
                    query["filter"]["cwd"] = json!(cwd);
                }
                let mut targets = Vec::new();
                loop {
                    let page = db.agent_directory(&query, &[])?;
                    targets.extend(page.entries.into_iter().map(|row| row.agent));
                    ensure!(targets.len() <= 1024, "too many agents; choose a narrower stop scope");
                    let Some(next) = page.next else { break; };
                    query["page"]["cursor"] = json!(next);
                }
                targets
            };
            for target in &targets {
                authorize(db, policy.as_ref(), &actor_lookup, target, workspace.as_deref(), archive, force)?;
            }
            Ok((targets.into_iter().map(|target| target.id).collect::<Vec<_>>(), workspace))
        }).await?;

        let mut stopped = Vec::new();
        for target in &targets {
            let receipt = self
                .apply_agent_lifecycle(
                    actor,
                    target,
                    workspace.as_deref(),
                    archive,
                    force,
                    hold_idle,
                )
                .await?;
            if archive {
                return Ok(receipt);
            }
            if receipt["stopped"] == true {
                stopped.push(target);
            }
        }
        Ok(
            json!({"stopped":selected_id && !stopped.is_empty(),"stoppedCount":stopped.len(),"agentIds":stopped}),
        )
    }

    async fn apply_agent_lifecycle(
        &self,
        actor: &Principal,
        id: &str,
        workspace: Option<&str>,
        archive: bool,
        force: bool,
        hold_idle: bool,
    ) -> Result<Value> {
        let worker = loop {
            let worker = self.lock_worker(id).await;
            let workers = self.workers.lock().await;
            let current = match (&worker, workers.get(id)) {
                (Some((w, _)), Some(current)) => Arc::ptr_eq(&w.dispatch, &current.dispatch),
                (None, None) => true,
                _ => false,
            };
            if !current {
                continue;
            }
            let actor = actor.clone();
            let target = id.to_owned();
            let workspace = workspace.map(str::to_owned);
            let policy = self.policy.clone();
            let active = self
                .db
                .call(move |db| {
                    let agent = db.agent(&target)?;
                    authorize(
                        db,
                        policy.as_ref(),
                        &actor,
                        &agent,
                        workspace.as_deref(),
                        archive,
                        force,
                    )?;
                    Ok(!agent.archived && busy(&agent))
                })
                .await?;
            if !archive && !hold_idle && !active {
                return Ok(json!({"stopped":false}));
            }
            self.hold_locked(id, None).await?;
            drop(workers);
            break (worker, active);
        };

        let (worker, active) = worker;
        let stopped = if let Some((worker, _)) = &worker
            && active
        {
            worker.stop_after_hold().await?
        } else {
            false
        };
        if !archive {
            return Ok(json!({"stopped":stopped}));
        }
        // Terminal events need the dispatch lock to persist the idle state.
        drop(worker);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let dispatch = self.lock_worker(id).await;
            let target = id.to_owned();
            let actor = actor.clone();
            let policy = self.policy.clone();
            let workspace = workspace.map(str::to_owned);
            let result = self
                .db
                .call(move |db| {
                    let record = db.agent(&target)?;
                    authorize(
                        db,
                        policy.as_ref(),
                        &actor,
                        &record,
                        workspace.as_deref(),
                        true,
                        force,
                    )?;
                    if busy(&record) {
                        return Ok(None);
                    }
                    Ok(Some(db.archive_agent(&target, true)?))
                })
                .await?;
            if let Some(result) = result {
                self.publish_agent_archive(id, &result.workspace_id, true);
                return Ok(
                    json!({"agentId":id,"status":"archived","archivedAt":result.archived_at}),
                );
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "agent did not settle before archive; pending prompts are held"
            );
            drop(dispatch);
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}
