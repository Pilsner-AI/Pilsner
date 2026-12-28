//! One durable queue owns all dispatches, including active-turn controls.
use super::*;
use crate::{access::Principal, dispatch::string, execution::Worker};
use pilsner_runtime::SendBehavior;
use pilsner_storage::{PromptParts, SteerResult};
use std::sync::atomic::Ordering;

#[derive(Clone, Copy)]
pub(super) enum Receipt {
    Legacy,
    Mcp,
    Scoped,
    SteerOnly,
}

enum PromptOrigin {
    Direct {
        mode: Receipt,
        notify: Option<agent_completion::Request>,
    },
    Heartbeat {
        label: String,
    },
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ScopedSend {
    agent: Option<String>,
    workspace: Option<String>,
    args: Value,
}

// Bound the expensive work independently of the database actor and network tasks.
pub(super) static DECODERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

// Creation receipts can identify rejected media without persisting parser details.
#[derive(Debug)]
pub(super) struct ImageInputError(anyhow::Error);

impl std::fmt::Display for ImageInputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for ImageInputError {}

pub(super) async fn prepare(host: &Host, actor: &Principal, args: &Value) -> Result<PromptParts> {
    if let Some(schema) = args.get("outputSchema") {
        ensure!(
            schema.is_object() && serde_json::to_vec(schema)?.len() <= 64 * 1024,
            "invalid turn output schema"
        );
        ensure!(
            args["activeTurnBehavior"]
                .as_str()
                .is_none_or(|s| s == "queue"),
            "a structured response requires its own queued turn"
        );
    }
    let text = match &args["prompt"] {
        Value::Null => None,
        Value::String(s) => Some(s),
        _ => anyhow::bail!("prompt must be a string"),
    };
    let raw = &args["attachments"];
    let (verified_upload_items, uploaded_images) = if let Some(items) = raw.as_array()
        && items.iter().any(|v| v["type"] == "uploaded_file")
    {
        ensure!(items.len() <= 32, "too many attachments");
        let (images, documents): (Vec<_>, Vec<_>) = items
            .iter()
            .filter(|v| v["type"] == "uploaded_file")
            .cloned()
            .partition(|v| v["role"] == "image");
        ensure!(
            images.len() <= inline_images::MAX_IMAGES,
            "too many uploaded images"
        );
        uploads::verify_documents(host, actor, documents).await?;
        (Some(items), images)
    } else {
        (None, vec![])
    };
    let images = uploads::resolve(host, actor, &args["images"], uploaded_images)
        .await
        .map_err(ImageInputError)?;
    let attachments = match verified_upload_items {
        Some(items) => attachments::normalize_verified_uploads(items)?,
        None => attachments::normalize(raw)?,
    };
    if images.is_empty()
        && text.is_none_or(|s| s.trim().is_empty())
        && (text.is_some() || !attachments.is_empty())
    {
        ensure!(
            !attachments::render("", &attachments)?.trim().is_empty(),
            "prompt is empty"
        );
    }
    Ok(PromptParts {
        attachments,
        images,
        output_schema: args.get("outputSchema").cloned(),
        sender: None,
        provider_switch: None,
        turn_trigger: None,
    })
}

pub(super) fn check_adapter(catalog: &pilsner_catalog::Catalog, provider: &str) -> Result<()> {
    use pilsner_catalog::Adapter;
    match catalog.enabled_adapter(provider) {
        Some(
            Adapter::Codex
            | Adapter::Claude
            | Adapter::Acp
            | Adapter::Pi
            | Adapter::Omp
            | Adapter::Muse
            | Adapter::Mock,
        ) => Ok(()),
        Some(Adapter::Opencode) => anyhow::bail!("provider does not support image prompts"),
        None => anyhow::bail!("unknown or disabled image provider"),
    }
}

impl Host {
    pub(super) async fn send_scoped(
        self: &Arc<Self>,
        actor: &Principal,
        request: Value,
        key: String,
    ) -> Result<Value> {
        let ScopedSend {
            agent,
            workspace,
            mut args,
        } = serde_json::from_value(request)?;
        let fields = args.as_object_mut().context("invalid send request")?;
        let legacy = match fields.remove("legacyReceipt") {
            None => false,
            Some(Value::Bool(flag)) => flag,
            _ => anyhow::bail!("invalid receipt mode"),
        };
        let steer_only = match fields.remove("hubSteerOnly") {
            None => false,
            Some(Value::Bool(true)) => true,
            _ => anyhow::bail!("invalid Hub steering request"),
        };
        ensure!(
            fields.keys().all(|k| matches!(
                k.as_str(),
                "id" | "prompt"
                    | "images"
                    | "outputSchema"
                    | "activeTurnBehavior"
                    | "sourceAgentId"
                    | "sourceAgentServerId"
            )),
            "unknown send argument"
        );
        let sender = agent_sender::parse(&args)?;
        ensure!(
            sender.as_ref().map(|s| &s.agent_id) == agent.as_ref(),
            "source agent does not match launch scope"
        );
        ensure!(
            matches!(
                args["activeTurnBehavior"].as_str(),
                Some("queue" | "steer" | "interrupt")
            ),
            "invalid send behavior"
        );
        if steer_only {
            ensure!(
                actor.origin == access::Origin::Local
                    && agent.is_none()
                    && workspace.is_none()
                    && uuid::Uuid::parse_str(&key).is_ok()
                    && args["activeTurnBehavior"] == "steer"
                    && args["images"].as_array().is_none_or(Vec::is_empty)
                    && args.get("outputSchema").is_none(),
                "Hub steering requires a keyed local request without delegated authority"
            );
        }
        let target = string(&args, "id")?;
        let (id, _) = self
            .resolve_agent_action(actor, "agent.send", target, workspace, agent)
            .await?;
        args["id"] = json!(id);
        if key.starts_with("automation-") {
            actor.check(self.policy.as_ref(), "schedule/run-once", &args)?;
        }
        let mode = if steer_only {
            Receipt::SteerOnly
        } else if legacy {
            Receipt::Legacy
        } else {
            Receipt::Scoped
        };
        let mut receipt = self
            .prompt_action_with_receipt(actor.clone(), "agent.send", &args, key, mode, None)
            .await?;
        receipt["agentId"] = json!(id);
        Ok(receipt)
    }

    pub(super) fn queue_changed(&self, agent: &str) {
        let _ = self.events.send(json!({"queueChanged":agent}));
    }

    pub(super) async fn prompt_action(
        self: &Arc<Self>,
        principal: Principal,
        action: &str,
        args: &Value,
        key: String,
    ) -> Result<Value> {
        self.prompt_action_with_receipt(principal, action, args, key, Receipt::Legacy, None)
            .await
    }

    pub(super) async fn prompt_action_with_receipt(
        self: &Arc<Self>,
        principal: Principal,
        action: &str,
        args: &Value,
        key: String,
        mode: Receipt,
        notify: Option<agent_completion::Request>,
    ) -> Result<Value> {
        self.accept_prompt(
            principal,
            action,
            args,
            key,
            PromptOrigin::Direct { mode, notify },
        )
        .await
    }

    pub(super) async fn scheduled_prompt_action(
        self: &Arc<Self>,
        principal: Principal,
        args: &Value,
        key: String,
        label: String,
    ) -> Result<Value> {
        self.accept_prompt(
            principal,
            "agent.send",
            args,
            key,
            PromptOrigin::Heartbeat { label },
        )
        .await
    }

    async fn accept_prompt(
        self: &Arc<Self>,
        principal: Principal,
        action: &str,
        args: &Value,
        key: String,
        origin: PromptOrigin,
    ) -> Result<Value> {
        let (mode, notify, trigger) = match origin {
            PromptOrigin::Direct { mode, notify } => (mode, notify, None),
            PromptOrigin::Heartbeat { label } => (
                Receipt::Legacy,
                None,
                Some(pilsner_storage::TurnTrigger::Heartbeat { label }),
            ),
        };
        let steer_only = matches!(mode, Receipt::SteerOnly);
        let detailed = !matches!(mode, Receipt::Legacy);
        let id = string(args, "id")?;
        let mut parts = if action == "agent.send" {
            ensure!(args["prompt"].is_string(), "missing prompt");
            prepare(self, &principal, args).await?
        } else {
            PromptParts::default()
        };
        parts.turn_trigger = trigger;
        let source = if action == "agent.send" {
            agent_sender::parse(args)?
        } else {
            None
        };
        if let Some(sender) = &source {
            ensure!(
                matches!(
                    principal.origin,
                    access::Origin::Local
                        | access::Origin::ManagedLocal
                        | access::Origin::RecoveryLocal
                ),
                "local agent attribution requires local owner access"
            );
            ensure!(
                sender
                    .server_id
                    .as_ref()
                    .is_none_or(|server| server == &self.server_id),
                "unverified source agent server"
            );
            ensure!(
                sender.agent_id != id,
                "an agent cannot send a message to itself"
            );
            principal.check(
                self.policy.as_ref(),
                "agent.get",
                &json!({"id":sender.agent_id}),
            )?;
        }
        let catalog = if parts.images.is_empty() {
            None
        } else {
            Some(self.config.read().await.catalog.clone())
        };
        let behavior = if args["activeTurnBehavior"].is_null() {
            SendBehavior::Queue
        } else {
            serde_json::from_value(args["activeTurnBehavior"].clone())?
        };
        let worker = self.lock_worker(&id).await;
        let worker = worker.as_ref().map(|(worker, _)| worker);
        if action == "agent.send"
            && args["prompt"] == "/goal clear"
            && !steer_only
            && parts.is_empty()
            && source.is_none()
            && parts.output_schema.is_none()
            && parts.turn_trigger.is_none()
            && args.get("sessionMode").is_none()
            && notify.is_none()
            && principal.origin == access::Origin::Local
            && !self.remote_listener
        {
            let aid = id.clone();
            let current = self.db.call(move |db| db.agent(&aid)).await?;
            if current.provider == "codex" {
                let launch = self.launch_spec(&current).await?;
                let scope = json!({"id":id,"workspaceId":current.workspace_id,"provider":"codex","model":launch.model});
                principal.check(self.policy.as_ref(), "agent.turn", &scope)?;
                ensure!(
                    launch.provider == pilsner_providers::Provider::Codex,
                    "Native goal commands require Codex"
                );
                let client_id = args["clientMessageId"].as_str().map(str::to_owned);
                ensure!(!key.is_empty() && key.len() <= 256, "invalid operation key");
                ensure!(
                    client_id
                        .as_ref()
                        .is_none_or(|id| !id.is_empty() && id.len() <= 512),
                    "invalid client message id"
                );
                let intent = matches!(mode, Receipt::Scoped).then_some(match behavior {
                    SendBehavior::Queue => "queue",
                    SendBehavior::Steer => "steer",
                    SendBehavior::Interrupt => "interrupt",
                });
                let aid = id.clone();
                let replay_key = key.clone();
                let replay = self
                    .db
                    .call(move |db| {
                        if db.has_message_receipt(&replay_key)? {
                            return Ok(true);
                        }
                        let agent = db.agent(&aid)?;
                        ensure!(
                            !agent.archived && !db.workspace(&agent.workspace_id)?.archived,
                            "inactive agent or workspace"
                        );
                        ensure!(
                            agent.status == "idle" && db.pending(&aid)?.is_empty(),
                            "Finish the active Codex work before clearing its goal"
                        );
                        Ok(false)
                    })
                    .await?;
                if !replay {
                    pilsner_providers::codex_goal::clear(launch).await?;
                }
                principal.check(self.policy.as_ref(), "agent.turn", &scope)?;
                let expected = current.session_id;
                let events = self.events.clone();
                return self.db.call(move |db| {
                    ensure!(db.agent(&id)?.session_id == expected, "Codex session changed");
                    let (message, rows) = db.record_handled_prompt(
                        &id, &key, ("/goal clear", "Codex goal cleared."), client_id.as_deref(), intent,
                    )?;
                    for row in rows { let _ = events.send(serde_json::to_value(row)?); }
                    Ok(json!({"ok":true,"accepted":true,"messageId":message,"disposition":"out_of_band"}))
                }).await;
            }
        }
        let plan_review = if action == "agent.send"
            && !steer_only
            && source.is_none()
            && parts.turn_trigger.is_none()
            && args["prompt"]
                .as_str()
                .is_some_and(|text| !text.trim().is_empty())
        {
            worker.and_then(|worker| {
                let mut binding = worker.scope();
                binding["choice"] = json!(pilsner_runtime::PermissionChoice::Deny);
                worker.pending.list().into_iter().find_map(|request| {
                    if request.kind != pilsner_runtime::PermissionKind::Plan {
                        return None;
                    }
                    // A follow-up rejects the pending plan for any provider
                    // that exposes a native Plan permission, including Claude.
                    binding["provider"] = json!(request.provider.id());
                    binding["requestId"] = json!(request.id);
                    self.may_dismiss_plan(&principal, &binding)
                        .then_some(request.id)
                })
            })
        } else {
            None
        };
        if steer_only {
            let id = id.clone();
            let record = self.db.call(move |db| db.agent(&id)).await?;
            ensure!(
                matches!(
                    self.config
                        .read()
                        .await
                        .catalog
                        .enabled_adapter(&record.provider),
                    Some(pilsner_catalog::Adapter::Pi | pilsner_catalog::Adapter::Omp)
                ),
                "provider does not support scoped Hub steering"
            );
        }
        if let Some(mode) = args.get("sessionMode") {
            ensure!(action == "agent.send", "session mode requires a prompt");
            let mode = agent_config::choice(mode)?.context("invalid session mode")?;
            let aid = id.clone();
            let receipt = key.clone();
            let (current, replay) = self
                .db
                .call(move |db| Ok((db.agent(&aid)?, db.has_message_receipt(&receipt)?)))
                .await?;
            let target = json!({
                "provider":current.provider, "modeId":mode,
                "sessionModeOnly":true, "delegated":source.is_some()
            });
            if !replay {
                self.prepare_switch(&principal, &current, &target, false)
                    .await?;
            }
            parts.provider_switch = Some(target);
        }
        let grants = self.grants.clone();
        let completion = self.completion.clone();
        let delegated = source.is_some();
        let agent = id.clone();
        let actor = principal.clone();
        let payload = json!({"prompt":args["prompt"],"messageId":args["messageId"],
            "clientMessageId":args["clientMessageId"],"clientQueueId":args["clientQueueId"]});
        let method = action.to_owned();
        let policy = self.policy.clone();
        let launch = worker.map(Worker::scope);
        let updates = self.attention_updates();
        let mock_catalog = if action == "agent.send" {
            Some(self.config.read().await.catalog.clone())
        } else {
            None
        };
        let mock_rejections = self.mock_rejections.clone();
        let diagnostics = self.db.1.clone();
        let events = self.events.clone();
        let (record, mut receipt, behavior) = self
            .db
            .call(move |db| {
                let id = agent;
                db.queue_revision(&id)?;
                let record = db.agent(&id)?;
                if let Some(mut sender) = source {
                    let source = db.agent(&sender.agent_id).context("unknown source agent")?;
                    ensure!(
                        !source.archived && !db.workspace(&source.workspace_id)?.archived,
                        "source agent is archived"
                    );
                    // Explicitly naming this host is equivalent to omitting it.
                    sender.server_id = None;
                    let title: String = source.title.chars().take(512).collect();
                    parts.sender = Some(sender.queued(Some(&title)));
                }
                if let Some(catalog) = &catalog {
                    check_adapter(catalog, &record.provider)?;
                }
                let running = record.status == "running";
                // Bind the requested action, not a fallback selected from transient queue state.
                let bind_intent = matches!(mode, Receipt::Scoped | Receipt::SteerOnly)
                    || (matches!(mode, Receipt::Mcp) && key.starts_with("mcp-v1-"));
                let intent = bind_intent.then_some(match behavior {
                    SendBehavior::Queue => "queue",
                    SendBehavior::Steer if steer_only => "steer-only",
                    SendBehavior::Steer => "steer",
                    SendBehavior::Interrupt => "interrupt",
                });
                let mut behavior = if plan_review.is_some() {
                    SendBehavior::Queue
                } else {
                    behavior
                };
                let replay = intent.is_some() && db.has_message_receipt(&key)?;
                ensure!(
                    !steer_only || replay || running,
                    "agent no longer has an active turn"
                );
                if method == "agent.send"
                    && payload["prompt"] == "/mock handled-command"
                    && parts.is_empty()
                    && parts.sender.is_none()
                    && parts.output_schema.is_none()
                    && parts.provider_switch.is_none()
                    && parts.turn_trigger.is_none()
                    && notify.is_none()
                    && mock_catalog.as_ref().is_some_and(|catalog| {
                        catalog.enabled_adapter(&record.provider)
                            == Some(pilsner_catalog::Adapter::Mock)
                    })
                {
                    let (message, rows) = db.record_handled_prompt(
                        &id,
                        &key,
                        ("/mock handled-command", "Mock command handled"),
                        payload["clientMessageId"].as_str(),
                        intent,
                    )?;
                    let mut result = json!({"ok":true,"accepted":true,"messageId":message});
                    if detailed && rows.is_empty() {
                        result["replayed"] = json!(true);
                    }
                    for row in rows {
                        let _ = events.send(serde_json::to_value(row)?);
                    }
                    return Ok((None, result, behavior));
                }
                if !replay
                    && detailed
                    && parts.sender.is_some()
                    && running
                    && behavior != SendBehavior::Queue
                    && db
                        .pending(&id)?
                        .iter()
                        .any(|item| !item.held && item.sender.is_some())
                {
                    ensure!(
                        behavior != SendBehavior::Interrupt,
                        "earlier agent messages are queued; send with queue to preserve their order"
                    );
                    behavior = SendBehavior::Queue;
                }
                if !replay
                    && running
                    && behavior != SendBehavior::Queue
                    && let Some(launch) = &launch
                {
                    actor.check(policy.as_ref(), "agent.turn", launch)?;
                    if behavior == SendBehavior::Interrupt {
                        actor.check(policy.as_ref(), "agent.stop", &json!({"id":id}))?;
                    }
                }
                let mut result = json!({"ok":true});
                // Keep timing through either return path from this writer job.
                let _enqueue;
                let message = if method == "agent.send" {
                    let prompt = payload["prompt"].as_str().context("missing prompt")?;
                    let permit = if let Some(notify) = &notify
                        && !db.has_message_receipt(&key)?
                    {
                        notify.check(db, &record.workspace_id)?;
                        Some(completion.reserve()?)
                    } else {
                        None
                    };
                    let mock_rejection = if running && behavior == SendBehavior::Steer {
                        Some((
                            "mockSteerAmbiguousFailures",
                            "Requested mock steer transport failure",
                        ))
                    } else if !running {
                        Some(("mockPromptRejections", "Requested mock prompt rejection"))
                    } else {
                        None
                    };
                    if let Some((option, message)) = mock_rejection
                        && record.provider_options.contains_key(option)
                        && mock_catalog.as_ref().is_some_and(|catalog| {
                            catalog.enabled_adapter(&record.provider)
                                == Some(pilsner_catalog::Adapter::Mock)
                        })
                        && !db.has_message_receipt(&key)?
                    {
                        let fixture =
                            pilsner_providers::MockFixture::parse(&record.provider_options)?;
                        let limit = if running {
                            fixture.steer_failures()
                        } else {
                            fixture.prompt_rejections()
                        };
                        if limit > 0 {
                            let mut used = mock_rejections
                                .lock()
                                .map_err(|_| anyhow::anyhow!("mock rejection state unavailable"))?;
                            let fixture_key = if running {
                                format!("{id}:steer")
                            } else {
                                id.clone()
                            };
                            ensure!(
                                used.contains_key(&fixture_key) || used.len() < 1_024,
                                "mock rejection fixture limit reached"
                            );
                            let count = used.entry(fixture_key).or_default();
                            if *count < limit {
                                *count += 1;
                                drop(used);
                                if !running {
                                    for row in
                                        db.record_rejected_mock_prompt(&id, prompt, message)?
                                    {
                                        let _ = events.send(serde_json::to_value(row)?);
                                    }
                                }
                                anyhow::bail!("{message}");
                            }
                        }
                    }
                    let client_id = payload["clientMessageId"].as_str();
                    let (message, new) = if let Some(diagnostics) = &diagnostics {
                        let (result, timing) = db.enqueue_with_intent_timed(
                            &id, &key, prompt, client_id, &parts, intent,
                        )?;
                        _enqueue = diagnostics.enqueue(timing);
                        result
                    } else {
                        db.enqueue_with_intent(&id, &key, prompt, client_id, &parts, intent)?
                    };
                    result["accepted"] = json!(true);
                    result["messageId"] = json!(message);
                    if !new {
                        if detailed {
                            result["replayed"] = json!(true);
                        }
                        if matches!(mode, Receipt::Scoped | Receipt::SteerOnly) {
                            match db.send_outcome(&id, &message)?.as_deref() {
                                Some("queued") => {
                                    result["deliveryStatus"] = json!("queued");
                                    result["activeTurnBehavior"] = json!("queue");
                                }
                                Some("completed" | "running") => {}
                                other => {
                                    result["deliveryError"] = json!(other.unwrap_or("interrupted"))
                                }
                            }
                        } else if db.pending(&id)?.iter().any(|p| p.id == message) {
                            result["deliveryStatus"] = json!("queued");
                            if detailed {
                                result["activeTurnBehavior"] = json!("queue");
                            }
                        }
                        return Ok((None, result, behavior));
                    }
                    if let Some((notify, permit)) = notify.zip(permit) {
                        completion.register(notify, &id, &message, actor.clone(), permit);
                        result["completionRegistered"] = json!(true);
                    }
                    if running && behavior == SendBehavior::Interrupt {
                        db.update_pending(&id, &message, "promote", None)?;
                    }
                    message
                } else {
                    let msg = if let Some(client) = payload["clientQueueId"].as_str() {
                        let Some(internal) = db.resolve_queue_id(&id, client)? else {
                            return Ok((None, json!({"ok":false,"reason":"not_found"}), behavior));
                        };
                        internal
                    } else {
                        string(&payload, "messageId")?
                    };
                    let rows = db.pending(&id)?;
                    let Some((index, item)) = rows
                        .iter()
                        .enumerate()
                        .find(|(_, p)| p.id == msg && !p.dispatching)
                    else {
                        let reason = if db.dispatching(&id, &msg)? {
                            "already_dispatching"
                        } else {
                            "not_found"
                        };
                        return Ok((None, json!({"ok":false,"reason":reason}), behavior));
                    };
                    let change = method
                        .strip_prefix("queue.")
                        .context("unknown queue method")?;
                    if db.update_pending(&id, &msg, change, payload["prompt"].as_str())? {
                        updates.settled(db, &id);
                    }
                    if change == "remove" {
                        grants.take(&id, &msg);
                        completion.withdraw(&msg);
                        return Ok((
                            Some(record),
                            json!({"ok":true,"item":item,"position":index+1}),
                            behavior,
                        ));
                    }
                    msg
                };
                result["messageId"] = json!(message);
                grants.assign(&id, &message, actor);
                Ok((Some(record), result, behavior))
            })
            .await?;
        let Some(record) = record else {
            return Ok(receipt);
        };
        if matches!(action, "queue.remove" | "queue.edit") {
            self.queue_changed(&id);
            return Ok(receipt);
        }
        if detailed {
            receipt["activeTurnBehavior"] = json!(behavior);
        }
        if record.status == "running" {
            let msg = string(&receipt, "messageId")?;
            if let (Some(w), Some(request)) = (worker, plan_review) {
                // The follow-up is durable, but cannot enter the finished native turn.
                // Settle the exact review; the driver records it before claiming the queue.
                let _ = w
                    .deliver_decision(request, pilsner_runtime::PermissionChoice::Deny.into())
                    .await;
            }
            // Steering never grants permission to stop a turn. On rejection
            // the original queue record stays eligible for normal dispatch.
            // A steer changes the current turn without creating a new authority
            // boundary. Queue delegated or untrusted input for its own turn.
            let applied = if let Some(w) = worker
                && !(behavior == SendBehavior::Steer
                    && ((w.policy_authority.is_some()
                        && (delegated || !permissions::supports_policy(self, &principal)))
                        || self.child_launches.active(&id)))
            {
                self.active_control(w, &id, &msg, behavior, steer_only)
                    .await?
            } else {
                false
            };
            if !applied && steer_only {
                let (agent, message) = (id.clone(), msg.clone());
                self.db
                    .call(move |db| db.withdraw_strict_steer(&agent, &message))
                    .await?;
                self.grants.take(&id, &msg);
                self.queue_changed(&id);
                receipt["deliveryError"] = json!("withdrawn");
                return Ok(receipt);
            }
            if !applied {
                receipt["deliveryStatus"] = json!("queued");
                receipt["activeTurnBehavior"] = json!("queue");
                self.queue_changed(&id);
            } else if detailed && behavior == SendBehavior::Steer {
                receipt["disposition"] = json!("steered");
            }
        }
        self.kick(record).await?;
        Ok(receipt)
    }

    async fn active_control(
        &self,
        w: &Worker,
        id: &str,
        msg: &str,
        behavior: SendBehavior,
        steer_only: bool,
    ) -> Result<bool> {
        if behavior == SendBehavior::Queue {
            return Ok(false);
        }
        if behavior == SendBehavior::Interrupt {
            if w.runtime.stop().await? {
                w.replacing.store(true, Ordering::SeqCst);
                return Ok(true);
            }
            return Ok(false);
        }
        let (a, m) = (id.to_owned(), msg.to_owned());
        let prompt = self
            .db
            .call(move |db| {
                if db.pending_has_parts(&a, &m)? {
                    return Ok(None);
                }
                let (text, id, sender) = if steer_only {
                    let Some(prompt) = db.begin_strict_steer(&a, &m)? else {
                        return Ok(None);
                    };
                    prompt
                } else {
                    db.begin_attributed_steer(&a, &m)?
                };
                Ok(Some(if let Some(sender) = sender {
                    agent_sender::render(&sender, &text, &id)
                } else {
                    text
                }))
            })
            .await?;
        let Some(prompt) = prompt else {
            return Ok(false);
        };
        let outcome = match w.runtime.steer_active(prompt).await {
            Ok(true) => SteerResult::Delivered,
            Ok(false) => SteerResult::Rejected,
            Err(_) => SteerResult::Unknown,
        };
        let (a, m) = (id.to_owned(), msg.to_owned());
        let completion = self.completion.clone();
        let row = self
            .db
            .call(move |db| {
                let row = db.finish_steer(&a, &m, outcome)?;
                match outcome {
                    SteerResult::Delivered => completion.activate(&a, &m, None),
                    SteerResult::Unknown => completion.withdraw(&m),
                    SteerResult::Rejected => {}
                }
                Ok(row)
            })
            .await?;
        if outcome != SteerResult::Rejected {
            self.grants.take(id, msg);
        }
        if let Some(event) = row {
            let _ = self.events.send(json!(event));
        }
        self.queue_changed(id);
        ensure!(
            outcome != SteerResult::Unknown,
            "steering outcome unknown; message held for review"
        );
        Ok(outcome == SteerResult::Delivered)
    }
}
