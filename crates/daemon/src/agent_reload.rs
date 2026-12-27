//! Reload one saved session without replaying its most recent prompt.
use super::*;
use crate::access::Principal;
use pilsner_storage::Agent;
use serde::Deserialize;

#[derive(Clone)]
pub(super) struct Report {
    count: usize,
    diverged: bool,
}
type Outcome = std::result::Result<Report, String>;
pub(super) type Reloads = Mutex<HashMap<String, watch::Receiver<Option<Outcome>>>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    workspace: Option<String>,
    agent: Option<String>,
    args: Target,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    id: String,
}

fn scope(agent: &Agent) -> Value {
    json!({"id":agent.id,"agentId":agent.id,"workspaceId":agent.workspace_id})
}

fn authorize(
    actor: &Principal,
    policy: &dyn access::AccessPolicy,
    agent: &Agent,
    graphical: bool,
) -> Result<()> {
    let scope = scope(agent);
    let check = |method| {
        actor
            .check(policy, method, &scope)
            .context("Agent reload denied")
    };
    check("agent.get")?;
    check("agent.reload")?;
    if graphical {
        check("refresh_agent_request")?;
    }
    if agent.archived {
        check("agent.restore")?;
    }
    if matches!(agent.status.as_str(), "running" | "initializing") {
        check("agent.stop")?;
    }
    Ok(())
}

impl Host {
    pub(super) async fn reload_agent(
        self: &Arc<Self>,
        actor: &Principal,
        input: Value,
        graphical: bool,
    ) -> Result<Value> {
        let Selection {
            workspace,
            agent,
            args: Target { id },
        } = serde_json::from_value(input)?;
        for field in [Some(&id), workspace.as_ref(), agent.as_ref()]
            .into_iter()
            .flatten()
        {
            ensure!(
                !field.is_empty()
                    && field.len() <= 256
                    && field.trim() == field
                    && !field.chars().any(char::is_control),
                "invalid agent selector"
            );
        }
        let policy = self.policy.clone();
        let caller = actor.clone();
        let target = self
            .db
            .call(move |db| {
                let workspace = if let Some(agent) = agent {
                    let source = db.agent(&agent).context("unknown launch agent")?;
                    ensure!(
                        !source.archived
                            && workspace
                                .as_ref()
                                .is_none_or(|id| id == &source.workspace_id),
                        "invalid launch workspace"
                    );
                    caller
                        .check(policy.as_ref(), "agent.get", &scope(&source))
                        .context("Agent reload denied")?;
                    Some(source.workspace_id)
                } else {
                    workspace
                };
                if let Some(workspace) = &workspace {
                    ensure!(
                        !db.workspace(workspace)?.archived,
                        "launch workspace is archived"
                    );
                }
                let id = if graphical {
                    id
                } else {
                    db.resolve_scoped_agent_id(&id, workspace.as_deref())?
                };
                let target = db.agent(&id)?;
                authorize(&caller, policy.as_ref(), &target, graphical)?;
                Ok(target)
            })
            .await?;

        // All sockets share one interruption and refresh per agent. Each
        // waiter must pass its own authorization check, including on return.
        let mut rx = {
            let mut pending = self.agent_reloads.lock().await;
            if let Some(existing) = pending.get(&target.id) {
                existing.clone()
            } else {
                ensure!(pending.len() < 8, "agent reloads are busy");
                let (tx, rx) = watch::channel(None);
                pending.insert(target.id.clone(), rx.clone());
                let host = self.clone();
                let actor = actor.clone();
                let id = target.id.clone();
                tokio::spawn(async move {
                    let outcome = host
                        .reload_saved_session(&actor, &id, graphical)
                        .await
                        .map_err(|error| error.to_string());
                    let mut pending = host.agent_reloads.lock().await;
                    pending.remove(&id);
                    tx.send_replace(Some(outcome));
                });
                rx
            }
        };
        let report = rx
            .wait_for(Option::is_some)
            .await
            .context("reload interrupted")?
            .clone()
            .context("reload returned no result")?
            .map_err(anyhow::Error::msg)?;
        authorize(actor, self.policy.as_ref(), &target, graphical)?;
        let mut receipt =
            json!({"agentId":target.id,"status":"reloaded","timelineSize":report.count});
        if graphical && report.diverged {
            receipt["historyDiverged"] = json!(true);
        }
        Ok(receipt)
    }

    async fn reload_saved_session(
        &self,
        actor: &Principal,
        id: &str,
        graphical: bool,
    ) -> Result<Report> {
        let restored = loop {
            let worker = self.lock_worker(id).await;
            let workers = self.workers.lock().await;
            ensure!(!*self.stop.borrow(), "host is shutting down");
            if !match (&worker, workers.get(id)) {
                (Some((w, _)), Some(current)) => Arc::ptr_eq(&w.dispatch, &current.dispatch),
                (None, None) => true,
                _ => false,
            } {
                continue;
            }
            let policy = self.policy.clone();
            let caller = actor.clone();
            let key = id.to_owned();
            let grants = self.grants.clone();
            let completion = self.completion.clone();
            self.db
                .call(move |db| {
                    let agent = db.agent(&key)?;
                    authorize(&caller, policy.as_ref(), &agent, graphical)?;
                    ensure!(
                        db.uncertain_rewind(&key)?.is_none(),
                        "conversation rewind unresolved"
                    );
                    db.hold_for_close(&key)?;
                    grants.clear(&key);
                    completion.stop(&key);
                    Ok(())
                })
                .await?;
            drop(workers);
            self.queue_changed(id);
            if let Some((w, _)) = &worker {
                let result = w.drain().await;
                let mut workers = self.workers.lock().await;
                if workers
                    .get(id)
                    .is_some_and(|current| Arc::ptr_eq(&current.dispatch, &w.dispatch))
                {
                    workers.remove(id);
                }
                result?;
            }
            let policy = self.policy.clone();
            let caller = actor.clone();
            let key = id.to_owned();
            let restored = self
                .db
                .call(move |db| {
                    let agent = db.agent(&key)?;
                    authorize(&caller, policy.as_ref(), &agent, graphical)?;
                    db.finish_agent_reload(&key)
                })
                .await?;
            self.usage_scopes.forget(id);
            self.publish_agent_archive(id, &restored.workspace_id, false);
            break restored;
        };
        let diverged = self.refresh_history(actor, &restored, graphical).await?;
        let path = self.home.join("data/pilsner.db");
        let key = id.to_owned();
        let count = tokio::task::spawn_blocking(move || {
            Store::read_snapshot(&path, |db| projected_len(db, &key))
        })
        .await??;
        Ok(Report { count, diverged })
    }

    // Compare against one saved thread and one launch configuration. A
    // concurrent turn, rewind, or queue change invalidates the DB cursor.
    async fn refresh_history(
        &self,
        actor: &Principal,
        restored: &Agent,
        graphical: bool,
    ) -> Result<bool> {
        if restored.provider != "codex" || restored.session_id.is_none() {
            return Ok(false);
        }
        let target = restored.id.clone();
        let Some(cursor) = self
            .db
            .call(move |db| db.codex_history_cursor(&target))
            .await?
        else {
            return Ok(false);
        };
        ensure!(
            restored.session_id.as_deref() == Some(cursor.session_id()),
            "agent session changed during reload"
        );
        let revision = self.config.read().await.launch_revision.clone();
        let mut launch = self
            .launch_spec(restored)
            .await
            .context("Cannot read the saved agent with the current provider settings")?;
        let context = agent_switch::scope(restored, &launch);
        let verify = || {
            authorize(actor, self.policy.as_ref(), restored, graphical)?;
            actor
                .check(self.policy.as_ref(), "agent.history.read", &context)
                .context("Native history read denied")
        };
        verify()?;
        ensure!(
            Arc::ptr_eq(&self.config.read().await.launch_revision, &revision),
            "provider configuration changed"
        );
        launch.timeout = Some(
            launch
                .timeout
                .unwrap_or(Duration::from_secs(15))
                .min(Duration::from_secs(15)),
        );
        let mut stop = self.stop.subscribe();
        let result = tokio::select! {
            biased;
            _ = stop.wait_for(|stop| *stop) => anyhow::bail!("host is shutting down"),
            result = pilsner_providers::read_codex_history(launch) => result,
        };
        let settings = self.config.read().await;
        ensure!(
            Arc::ptr_eq(&settings.launch_revision, &revision),
            "provider configuration changed"
        );
        verify()?;
        let Ok(turns) = result else {
            // A provider may not support a full, unambiguous history read.
            // Keep the saved conversation usable; never replay user input.
            tracing::debug!("saved Codex history could not be compared");
            return Ok(false);
        };
        let turns: Vec<_> = turns
            .into_iter()
            .map(|turn| pilsner_storage::SavedCodexTurn {
                id: turn.id,
                prompt: turn.prompt,
                response: turn.response,
                summaries: turn.summaries,
            })
            .collect();
        let policy = self.policy.clone();
        let caller = actor.clone();
        let id = restored.id.clone();
        let appended = self
            .db
            .call(move |db| {
                let agent = db.agent(&id)?;
                authorize(&caller, policy.as_ref(), &agent, graphical)?;
                caller
                    .check(policy.as_ref(), "agent.history.read", &context)
                    .context("Native history read denied")?;
                db.reconcile_codex_history(&cursor, &turns)
            })
            .await?;
        let Some(events) = appended else {
            return Ok(true);
        };
        for event in events {
            let _ = self.events.send(json!(event));
        }
        Ok(false)
    }
}

// Match the graphical timeline projection without allocating any message
// bodies. A hidden event or a retired sequence breaks adjacency.
pub(super) fn projected_len(db: &Store, id: &str) -> Result<usize> {
    let mut count = 0;
    let mut merge = None;
    db.visit_timeline_kinds(id, |seq, kind, text| {
        let next = match kind {
            "text_delta" | "assistant_message" if text => Some("assistant_message"),
            "reasoning_delta" if text => Some("reasoning"),
            "user_message" | "interrupted" | "failed" | "steer_uncertain" | "provider_switch"
            | "text_delta" | "assistant_message" | "reasoning_delta" => None,
            _ => return,
        };
        if next.is_none() || merge != next.map(|k| (seq, k)) {
            count += 1;
        }
        merge = next.and_then(|k| seq.checked_add(1).map(|n| (n, k)));
    })?;
    Ok(count)
}
