//! Resolve and authorize local agent actions before applying lifecycle changes.
use super::*;
use crate::access::{Origin, Principal};
use pilsner_runtime::SendBehavior;

pub(super) fn handles(action: &str) -> bool {
    matches!(
        action,
        "mcp.agent.send" | "mcp.agent.cancel" | "mcp.agent.archive" | "mcp.agent.close"
    )
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    workspace: Option<String>,
    agent: Option<String>,
    args: Value,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Target {
    agent_id: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Prompt {
    agent_id: String,
    prompt: String,
    session_mode: Option<String>,
    active_turn_behavior: Option<SendBehavior>,
    notify_on_finish: Option<bool>,
}

fn valid_context(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
}

fn busy(status: &str) -> bool {
    matches!(status, "initializing" | "running")
}

fn agent_scope(agent: &pilsner_storage::Agent) -> Value {
    json!({"id":agent.id,"agentId":agent.id,"workspaceId":agent.workspace_id})
}

async fn observed_start(
    events: &mut broadcast::Receiver<Value>,
    target: &str,
    message: &str,
) -> bool {
    tokio::time::timeout(Duration::from_secs(1), async {
        let mut selected = false;
        while let Ok(event) = events.recv().await {
            if event["agentId"] != target {
                continue;
            }
            match event["kind"].as_str() {
                Some("user_message") if event["data"]["steered"] != true => {
                    selected = event["data"]["clientMessageId"] == message;
                }
                Some("text_delta" | "reasoning_delta" | "completed") if selected => return true,
                Some("native") if selected && event["data"]["kind"] == "turn/started" => {
                    return true;
                }
                Some("failed" | "cancelled" | "interrupted") if selected => return false,
                _ => {}
            }
        }
        false
    })
    .await
    .unwrap_or(false)
}

impl Host {
    // Resolve the caller and target in a single database job. CLI and MCP
    // must authorize the same canonical resource, including prefix lookups.
    pub(super) async fn resolve_agent_action(
        &self,
        principal: &Principal,
        method: &'static str,
        target: String,
        workspace: Option<String>,
        agent: Option<String>,
    ) -> Result<(String, Option<agent_completion::Request>)> {
        ensure!(
            workspace.as_deref().is_none_or(valid_context)
                && agent.as_deref().is_none_or(valid_context),
            "invalid agent action launch context"
        );
        let actor = principal.clone();
        let policy = self.policy.clone();
        self.db
            .call(move |db| {
                let caller = agent
                    .map(|id| {
                        // A launch context names the exact caller, never a prefix.
                        let caller = db.agent(&id).context("unknown launch agent")?;
                        ensure!(
                            db.resolve_tool_agent(&id, Some(&caller.workspace_id))? == id,
                            "invalid launch agent"
                        );
                        ensure!(!caller.archived, "launch agent is archived");
                        ensure!(
                            workspace.as_ref().is_none_or(|w| w == &caller.workspace_id),
                            "launch agent is outside the launch workspace"
                        );
                        actor.check(policy.as_ref(), "agent.get", &agent_scope(&caller))?;
                        Ok(caller)
                    })
                    .transpose()?;
                let workspace = caller
                    .as_ref()
                    .map(|a| a.workspace_id.as_str())
                    .or(workspace.as_deref());
                if let Some(workspace) = workspace {
                    ensure!(
                        !db.workspace(workspace)?.archived,
                        "launch workspace is archived"
                    );
                }
                let id = db.resolve_tool_agent(&target, workspace)?;
                let recipient = db.agent(&id)?;
                actor.check(policy.as_ref(), method, &agent_scope(&recipient))?;
                Ok((
                    id,
                    caller.map(|caller| agent_completion::Request::from_agent(&caller)),
                ))
            })
            .await
    }

    pub(super) async fn mcp_agent_action(
        self: &Arc<Self>,
        principal: &Principal,
        action: &str,
        request: Value,
        key: String,
    ) -> Result<Value> {
        ensure!(
            matches!(
                principal.origin,
                Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
            ),
            "local agent tool session required"
        );
        let Request {
            workspace,
            agent,
            args,
        } = serde_json::from_value(request)?;
        let (method, target, prompt) = match action {
            "mcp.agent.send" => {
                if let Some(mode) = args.get("sessionMode") {
                    agent_config::choice(mode)?.context("invalid session mode")?;
                }
                ensure!(
                    args.get("activeTurnBehavior")
                        .is_none_or(|value| !value.is_null()),
                    "invalid activeTurnBehavior"
                );
                ensure!(
                    args.get("notifyOnFinish").is_none_or(Value::is_boolean),
                    "invalid notifyOnFinish flag"
                );
                let prompt: Prompt = serde_json::from_value(args)?;
                ensure!(
                    !prompt.prompt.trim().is_empty()
                        && prompt.prompt.len() <= 32 * 1024
                        && !prompt.prompt.contains('\0'),
                    "invalid prompt"
                );
                ("agent.send", prompt.agent_id.clone(), Some(prompt))
            }
            "mcp.agent.cancel" => {
                let target: Target = serde_json::from_value(args)?;
                ("agent.stop", target.agent_id, None)
            }
            "mcp.agent.close" => {
                let target: Target = serde_json::from_value(args)?;
                ("agent.close", target.agent_id, None)
            }
            "mcp.agent.archive" => {
                let target: Target = serde_json::from_value(args)?;
                ("agent.archive", target.agent_id, None)
            }
            _ => anyhow::bail!("unknown agent action"),
        };
        let (id, sender) = self
            .resolve_agent_action(principal, method, target, workspace, agent)
            .await?;

        if let Some(prompt) = prompt {
            let behavior = prompt.active_turn_behavior.unwrap_or(if sender.is_some() {
                SendBehavior::Steer
            } else {
                SendBehavior::Interrupt
            });
            let top_level = sender.is_none();
            let notifying = prompt.notify_on_finish.unwrap_or(!top_level);
            ensure!(
                !notifying || !top_level,
                "completion notifications require a launch agent"
            );
            let mut events = self.events.subscribe();
            let mut args = json!({"id":id,"prompt":prompt.prompt,"activeTurnBehavior":behavior});
            if let Some(mode) = prompt.session_mode {
                args["sessionMode"] = json!(mode);
            }
            if let Some(sender) = &sender {
                args["sourceAgentId"] = json!(sender.caller);
            }
            let receipt = self
                .prompt_action_with_receipt(
                    principal.clone(),
                    method,
                    &args,
                    key,
                    prompts::Receipt::Mcp,
                    sender.filter(|_| notifying),
                )
                .await?;
            let message = receipt["messageId"]
                .as_str()
                .context("prompt receipt missing ID")?;
            let effective = receipt
                .get("activeTurnBehavior")
                .cloned()
                .unwrap_or_else(|| json!(behavior));
            let steered = receipt["disposition"] == "steered";
            let started = !steered
                && receipt["replayed"] != true
                && top_level
                && effective != "queue"
                && observed_start(&mut events, &id, message).await;
            let target = id.clone();
            let status = self
                .db
                .call(move |db| Ok(db.agent(&target)?.status))
                .await?;
            let status = match status.as_str() {
                "initializing" | "idle" | "running" | "error" | "closed" => status,
                _ => "idle".into(),
            };
            let mut result = json!({"success":true,"status":status,"messageId":message,
                "activeTurnBehavior":effective});
            if receipt["replayed"] == true {
                if receipt["deliveryStatus"] == "queued" {
                    result["deliveryStatus"] = json!("queued");
                }
                result["guidance"] = json!(
                    "This message was already accepted. Inspect the agent for its latest state."
                );
            } else if steered {
                result["disposition"] = json!("steered");
                result["guidance"] = json!("The message was delivered to the running turn.");
            } else if started {
                result["disposition"] = json!("turn_started");
                result["guidance"] = json!(
                    "The provider started the turn. Use get_agent_status to check its progress."
                );
            } else {
                result["deliveryStatus"] = json!("queued");
                result["guidance"] = json!(
                    "The host accepted the message for delivery. Use get_agent_status to check its progress."
                );
            }
            if receipt["completionRegistered"] == true {
                result["guidance"] = json!(format!(
                    "{} {}",
                    result["guidance"].as_str().unwrap_or_default(),
                    agent_completion::GUIDANCE
                ));
            }
            return Ok(result);
        }
        if method == "agent.close" {
            self.close_agent(principal, &id).await?;
            return Ok(json!({"success":true}));
        }
        if method == "agent.stop" {
            return Ok(json!({"success":self.stop_agent(&id, Some((principal, method))).await?}));
        }

        self.stop_agent(&id, Some((principal, method))).await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let target = id.clone();
            let actor = principal.clone();
            let policy = self.policy.clone();
            let updated = self
                .db
                .call(move |db| {
                    let record = db.agent(&target)?;
                    if busy(&record.status) {
                        return Ok(None);
                    }
                    actor.check(policy.as_ref(), "agent.archive", &agent_scope(&record))?;
                    Ok(Some(db.archive_agent(&target, true)?))
                })
                .await?;
            if let Some(updated) = updated {
                self.publish_agent_archive(&id, &updated.workspace_id, true);
                return Ok(json!({"success":true}));
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "agent did not settle before archive; pending prompts were preserved"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn close_agent(&self, actor: &Principal, id: &str) -> Result<()> {
        loop {
            let worker = self.lock_worker(id).await;
            let workers = self.workers.lock().await;
            ensure!(!*self.stop.borrow(), "host is shutting down");
            let current = match (&worker, workers.get(id)) {
                (Some((worker, _)), Some(current)) => {
                    Arc::ptr_eq(&worker.dispatch, &current.dispatch)
                }
                (None, None) => true,
                _ => false,
            };
            if !current {
                continue;
            }

            let target = id.to_owned();
            let policy = self.policy.clone();
            let actor = actor.clone();
            let delivery = self.completion_delivery();
            let live = worker.is_some();
            let (workspace, terminal) = self
                .db
                .call(move |db| {
                    let agent = db.agent(&target)?;
                    let scope = agent_scope(&agent);
                    actor.check(policy.as_ref(), "agent.close", &scope)?;
                    ensure!(
                        !db.workspace(&agent.workspace_id)?.archived,
                        "workspace is archived"
                    );
                    if busy(&agent.status) {
                        actor.check(policy.as_ref(), "agent.stop", &scope)?;
                    }
                    let terminal = if live {
                        db.hold_for_close(&target)?;
                        None
                    } else {
                        db.close_agent(&target)?
                    };
                    delivery.grants.clear(&target);
                    delivery.registrations.stop(&target);
                    if terminal.is_some() {
                        delivery.settle(db, &target, "cancelled", false);
                    }
                    Ok((agent.workspace_id, terminal))
                })
                .await?;

            if let Some((worker, _dispatch)) = &worker {
                drop(workers);
                worker.drain().await?;

                let target = id.to_owned();
                let delivery = self.completion_delivery();
                let result = self
                    .db
                    .call(move |db| {
                        let terminal = db.close_agent(&target)?;
                        delivery.grants.clear(&target);
                        delivery.registrations.stop(&target);
                        if terminal.is_some() {
                            delivery.settle(db, &target, "cancelled", false);
                        }
                        Ok(terminal)
                    })
                    .await;
                let mut workers = self.workers.lock().await;
                if workers
                    .get(id)
                    .is_some_and(|current| Arc::ptr_eq(&current.dispatch, &worker.dispatch))
                {
                    workers.remove(id);
                }
                self.publish_agent_close(id, &workspace, result?);
            } else {
                self.publish_agent_close(id, &workspace, terminal);
            }
            return Ok(());
        }
    }

    fn publish_agent_close(
        &self,
        id: &str,
        workspace: &str,
        terminal: Option<pilsner_storage::Event>,
    ) {
        if let Some(terminal) = terminal {
            let _ = self.events.send(json!(terminal));
        }
        let _ = self
            .events
            .send(json!({"agentId":id,"kind":"agent_closed"}));
        self.queue_changed(id);
        let _ = self.events.send(json!({"workspaceChanged":workspace}));
    }

    pub(super) async fn stop_agent(
        &self,
        id: &str,
        check: Option<(&Principal, &'static str)>,
    ) -> Result<bool> {
        let worker = self.lock_worker(id).await;
        self.hold_locked(id, check).await?;
        if let Some((w, _dispatch)) = &worker {
            return Ok(w.stop_after_hold().await?);
        }
        Ok(false)
    }

    // The caller owns the worker dispatch guard through the hold and stop.
    pub(super) async fn hold_locked(
        &self,
        id: &str,
        check: Option<(&Principal, &'static str)>,
    ) -> Result<()> {
        let target = id.to_owned();
        let check = check.map(|(actor, method)| (actor.clone(), method));
        let updates = self.attention_updates();
        let policy = self.policy.clone();
        let grants = self.grants.clone();
        let completion = self.completion.clone();
        self.db
            .call(move |db| {
                let agent = db.agent(&target)?;
                if let Some((actor, method)) = check {
                    let scope = agent_scope(&agent);
                    if method == "cancel_agent_request" {
                        ensure!(
                            !agent.archived && !db.workspace(&agent.workspace_id)?.archived,
                            "inactive agent"
                        );
                        super::wire::agent_resume::check_cancel(policy.as_ref(), &actor, &agent)?;
                    } else {
                        actor.check(policy.as_ref(), method, &scope)?;
                    }
                    if method == "agent.archive" {
                        ensure!(
                            !db.workspace(&agent.workspace_id)?.archived,
                            "workspace is archived"
                        );
                        if busy(&agent.status) {
                            actor.check(policy.as_ref(), "agent.stop", &scope)?;
                        }
                    }
                }
                if db.hold(&target)? {
                    updates.settled(db, &target);
                }
                grants.clear(&target);
                completion.stop(&target);
                Ok(())
            })
            .await?;
        self.queue_changed(id);
        Ok(())
    }

    pub(super) fn publish_agent_archive(&self, id: &str, workspace: &str, archived: bool) {
        Self::notify_agent_archive(&self.events, id, workspace, archived);
    }

    pub(super) fn notify_agent_archive(
        events: &tokio::sync::broadcast::Sender<Value>,
        id: &str,
        workspace: &str,
        archived: bool,
    ) {
        let _ = events.send(json!({"agentId":id,
            "kind":if archived{"agent_archived"}else{"agent_created"}}));
        let _ = events.send(json!({"workspaceChanged":workspace,"archiveChanged":"agents"}));
    }
}
