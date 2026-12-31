mod deltas;
use super::*;
use pilsner_providers::{LaunchRequest, ProviderEvent};
use pilsner_runtime::{AgentRuntime, RuntimeEvent, SendBehavior};
use pilsner_storage::Agent;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::{sync::Notify, time::Instant};

#[cfg(not(test))]
const IDLE_RUNTIME_TIMEOUT: Duration = Duration::from_secs(3600);
#[cfg(test)]
const IDLE_RUNTIME_TIMEOUT: Duration = Duration::from_secs(1);

enum IdleRetirement {
    Retry,
    Disabled,
    Finished,
}

#[derive(Clone)]
pub(super) struct Worker {
    pub wake: Arc<Notify>,
    pub runtime: Arc<AgentRuntime>,
    pub policy_authority: Option<permissions::TurnAuthority>,
    pub dispatch: Arc<Mutex<()>>,
    pub replacing: Arc<AtomicBool>,
    explicit_stop: Arc<AtomicBool>,
    shutdown_interrupt: Arc<AtomicBool>,
    pub retired: Arc<AtomicBool>,
    pub closing: watch::Sender<bool>,
    pub finished: Arc<Notify>,
    launch: Arc<std::sync::RwLock<Value>>,
    pub pending: permissions::Pending,
    swarm_turn: Arc<std::sync::Mutex<Option<SwarmTurn>>>,
}

struct SwarmTurn {
    message: String,
    runtime_id: u64,
    interrupt_requested: bool,
}

impl Worker {
    // Caller holds dispatch, which pins this worker and its durable queue head.
    pub(super) async fn interrupt_swarm_turn(&self, message: &str) -> bool {
        let runtime_id = {
            let mut slot = self.swarm_turn.lock().unwrap();
            let Some(turn) = slot.as_mut().filter(|turn| turn.message == message) else {
                return false;
            };
            if turn.interrupt_requested
                || *self.closing.borrow()
                || self.explicit_stop.load(Ordering::Acquire)
            {
                return false;
            }
            turn.interrupt_requested = true;
            turn.runtime_id
        };
        match tokio::time::timeout(
            Duration::from_secs(4),
            self.runtime.interrupt_exact(runtime_id),
        )
        .await
        {
            Ok(Ok(true)) => true,
            Ok(Ok(false)) => {
                if let Some(turn) = self
                    .swarm_turn
                    .lock()
                    .unwrap()
                    .as_mut()
                    .filter(|turn| turn.runtime_id == runtime_id)
                {
                    turn.interrupt_requested = false;
                }
                false
            }
            // A timed out reply is not confirmation. Retain the marker so a
            // later exact provider confirmation can leave sibling work queued.
            _ => false,
        }
    }
    // The caller holds dispatch. Let the driver commit the final provider
    // event without taking that lock before we release the runtime.
    pub(super) async fn drain(&self) -> Result<()> {
        self.replacing.store(false, Ordering::SeqCst);
        self.closing.send_replace(true);
        match self.runtime.shutdown().await {
            Ok(()) | Err(pilsner_runtime::RuntimeError::Closed) => (),
            Err(error) => return Err(error.into()),
        }
        self.finished.notified().await;
        Ok(())
    }

    pub(super) async fn stop_after_hold(&self) -> Result<bool, pilsner_runtime::RuntimeError> {
        self.explicit_stop.store(true, Ordering::Release);
        self.replacing.store(false, Ordering::SeqCst);
        self.runtime.stop().await
    }

    pub(super) fn scope(&self) -> Value {
        self.launch.read().unwrap().clone()
    }
    pub(super) fn set_scope(&self, next: Value) {
        *self.launch.write().unwrap() = next;
    }
}

async fn wait_for_close(closing: &mut watch::Receiver<bool>) {
    let _ = closing.wait_for(|closing| *closing).await;
}

impl Host {
    // Publish while holding the live config write guard so observers see updates in order.
    pub(super) fn publish_idle_runtime_cleanup(&self, enabled: bool) {
        self.idle_runtime_cleanup.send_if_modified(|current| {
            let changed = *current != enabled;
            *current = enabled;
            changed
        });
    }

    async fn retire_idle_worker(&self, id: &str, worker: &Worker) -> Result<IdleRetirement> {
        let mut workers = self.workers.lock().await;
        let Ok(_dispatch) = worker.dispatch.try_lock() else {
            return Ok(IdleRetirement::Retry);
        };
        if *worker.closing.borrow()
            || !workers
                .get(id)
                .is_some_and(|current| Arc::ptr_eq(&current.dispatch, &worker.dispatch))
        {
            return Ok(IdleRetirement::Finished);
        }
        let key = id.to_owned();
        if self
            .db
            .call(move |db| Ok(db.next_pending(&key)?.is_some()))
            .await?
        {
            return Ok(IdleRetirement::Retry);
        }
        // Keep the live decision stable through removal. Lock order matches kick.
        let config = self.config.read().await;
        if !config.idle_runtime_cleanup {
            return Ok(IdleRetirement::Disabled);
        }
        worker.retired.store(true, Ordering::Release);
        workers.remove(id);
        Ok(IdleRetirement::Finished)
    }

    pub(super) async fn launch_spec(&self, a: &Agent) -> Result<LaunchRequest> {
        Ok(self.launch_settings(a, None).await?.0)
    }

    pub(super) async fn launch_settings(
        &self,
        a: &Agent,
        token: Option<&str>,
    ) -> Result<(
        LaunchRequest,
        Option<pilsner_domain::tool_policy::ToolPolicy>,
    )> {
        let wid = a.workspace_id.clone();
        let id = a.id.clone();
        let provider = a.provider.clone();
        let (ws, instructions, mcp_servers, environment, policy) = self
            .db
            .call(move |db| {
                Ok((
                    db.workspace(&wid)?,
                    db.agent_instructions(&id, &provider)?,
                    db.agent_mcp_servers(&id, &provider)?,
                    db.agent_environment(&id, &provider)?,
                    db.agent_tool_policy(&id, &provider)?,
                ))
            })
            .await?;
        ensure!(!ws.archived && !a.archived, "archived session");
        let config = self.config.read().await;
        let timeout = config
            .providers
            .get(&a.provider)
            .and_then(|p| p.timeout_seconds)
            .map(Duration::from_secs);
        let mut request = config.catalog.launch(
            &a.provider,
            ws.cwd,
            "",
            &pilsner_catalog::LaunchOptions {
                model: a.model.clone(),
                mode_id: a.mode_id.clone(),
                session_id: a.session_id.clone(),
                timeout,
            },
        )?;
        if instructions.is_some() {
            ensure!(
                request.provider == pilsner_providers::Provider::Codex,
                "system prompts are supported only by Codex"
            );
            request.system_prompt = instructions;
        }
        request.mcp_servers = mcp_servers;
        request.retain_native_background = matches!(
            request.provider,
            pilsner_providers::Provider::Claude
                | pilsner_providers::Provider::Codex
                | pilsner_providers::Provider::OpenCode
        ) && request.mcp_servers.is_none()
            && policy.is_none()
            && !self.remote_listener
            && token.is_none();
        request.select_thinking(a.thinking_option_id.clone())?;
        request.env.extend(environment);
        // CLI commands launched by a provider must address this exact host and
        // conversation, even if the daemon was started from another agent.
        request.env.insert(
            "PILSNER_VOICE_TOOLS".into(),
            config.voice.is_some().to_string(),
        );
        request.env.insert("PILSNER_AGENT_ID".into(), a.id.clone());
        request
            .env
            .insert("PILSNER_WORKSPACE_ID".into(), a.workspace_id.clone());
        request
            .env
            .insert("PILSNER_AGENT_SERVER_ID".into(), self.server_id.clone());
        request.env.insert(
            "PILSNER_HOME".into(),
            self.home.to_str().context("invalid host home")?.to_owned(),
        );
        if self.listen.ip().is_loopback() && !self.remote_listener {
            let tools = config
                .providers
                .get(&a.provider)
                .and_then(|provider| provider.tools.as_ref());
            config.tools.inject(&mut request, tools, token)?;
        }
        if !a.provider_options.is_empty() && request.provider == pilsner_providers::Provider::Mock {
            let mut fixture = pilsner_providers::MockFixture::parse(&a.provider_options)?;
            if fixture.has_response_sequence() {
                let id = a.id.clone();
                fixture
                    .set_prior_prompts(self.db.call(move |db| db.mock_prior_prompts(&id)).await?);
            }
            request.mock_fixture = Some(fixture);
        } else if !a.provider_options.is_empty() {
            request.native_approval = pilsner_domain::native_approval::select(&a.provider_options)
                .map_err(|message| anyhow::anyhow!("{message}"))?;
            ensure!(
                request.provider == pilsner_providers::Provider::Codex
                    || (!a.provider_options.contains_key("plan_mode")
                        && !a.provider_options.contains_key("service_tier")),
                "saved collaboration settings require Codex"
            );
            request.codex_plan_mode = a.provider_options.get("plan_mode").and_then(Value::as_bool);
            request.codex_service_tier = a
                .provider_options
                .get("service_tier")
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        Ok((request, policy))
    }

    pub(super) async fn lock_worker(
        &self,
        id: &str,
    ) -> Option<(Worker, tokio::sync::OwnedMutexGuard<()>)> {
        loop {
            let worker = self.workers.lock().await.get(id).cloned()?;
            let guard = worker.dispatch.clone().lock_owned().await;
            if self
                .workers
                .lock()
                .await
                .get(id)
                .is_some_and(|current| Arc::ptr_eq(&current.dispatch, &worker.dispatch))
            {
                return Some((worker, guard));
            }
            // The worker could have been retired while we waited.
        }
    }

    pub(super) async fn stop_workers(&self) {
        let workers = std::mem::take(&mut *self.workers.lock().await);
        let mut tasks = tokio::task::JoinSet::new();
        for (_, w) in workers {
            tasks.spawn(async move {
                let dispatch = w.dispatch.lock().await;
                if !*w.closing.borrow() {
                    w.shutdown_interrupt.store(true, Ordering::Release);
                    let _ = w.runtime.shutdown().await;
                    drop(dispatch);
                    w.finished.notified().await;
                }
            });
        }
        while tasks.join_next().await.is_some() {}
    }
    pub(super) async fn kick(self: &Arc<Self>, a: Agent) -> Result<()> {
        let mut workers = self.workers.lock().await;
        ensure!(!*self.stop.borrow(), "host is shutting down");
        if let Some(w) = workers.get(&a.id) {
            w.wake.notify_one();
            return Ok(());
        }
        // A switch away from a disabled profile must not require the old
        // executable. The idle template cannot run until dispatch authorizes it.
        let aid = a.id.clone();
        let Some((a, head)) = self
            .db
            .call(move |db| {
                db.next_dispatch(&aid)?
                    .map(|head| Ok((db.agent(&aid)?, head)))
                    .transpose()
            })
            .await?
        else {
            // A close may have held this submission before it reached kick.
            return Ok(());
        };
        let initial = match head.target {
            Some(target) => pilsner_storage::switch_target(&a, &target)?,
            None => a.clone(),
        };
        let (template, policy) = match self.launch_settings(&initial, None).await {
            Ok(t) => t,
            Err(e) => {
                let aid = a.id.clone();
                let message = e.to_string();
                let delivery = self.completion_delivery();
                let alerts = self.attention_updates();
                let event = self
                    .db
                    .call(move |db| {
                        let event = db.record(&aid, "failed", json!({"message":message}))?;
                        alerts.terminal(db, &event);
                        delivery.settle(db, &aid, "failed", false);
                        Ok(event)
                    })
                    .await?;
                let _ = self.events.send(json!(event));
                let _ = self.events.send(json!({"workspaceChanged":a.workspace_id}));
                self.queue_changed(&a.id);
                return Err(e);
            }
        };
        let (send, recv) = mpsc::channel(128);
        let (requests, mut permissions) = mpsc::channel(32);
        let listener = pilsner_runtime::PermissionListener::new(requests, Duration::from_secs(300));
        let worker = Worker {
            dispatch: Default::default(),
            replacing: Default::default(),
            explicit_stop: Default::default(),
            shutdown_interrupt: Default::default(),
            retired: Default::default(),
            closing: watch::channel(false).0,
            finished: Default::default(),
            launch: Arc::new(std::sync::RwLock::new(agent_switch::scope(
                &initial, &template,
            ))),
            pending: Default::default(),
            swarm_turn: Default::default(),
            wake: Arc::new(Notify::new()),
            runtime: Arc::new(AgentRuntime::spawn_durable_with_permissions(
                template, send, listener,
            )),
            policy_authority: policy.as_ref().map(|_| Default::default()),
        };
        workers.insert(a.id.clone(), worker.clone());
        let host = self.clone();
        let permission_events = self.events.clone();
        let permission_alerts = self.attention_updates();
        let permission_db = self.db.clone();
        let pending = worker.pending.clone();
        let aid = a.id.clone();
        let workspace = a.workspace_id.clone();
        let provider = initial.provider.clone();
        let automatic = worker.policy_authority.clone().zip(policy);
        let runtime = Arc::downgrade(&worker.runtime);
        let policy_host = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut automated = std::collections::HashSet::new();
            let mut reviewed_plans = HashMap::new();
            while let Some(event) = permissions.recv().await {
                if let Some((authority, policy)) = &automatic {
                    match &event {
                        pilsner_runtime::PermissionEvent::Requested { request } => {
                            let (Some(host), Some(runtime)) =
                                (policy_host.upgrade(), runtime.upgrade())
                            else {
                                break;
                            };
                            if let Some(decision) = authority
                                .automatic(&host, policy, &aid, &workspace, &provider, request)
                            {
                                automated.insert(request.id);
                                // Only the provider's settlement records the actual outcome. Don't expose
                                // an automatic decision as a pending human approval, even on timeout.
                                let _ = runtime.resolve_permission(request.id, decision).await;
                                continue;
                            }
                        }
                        pilsner_runtime::PermissionEvent::Resolved { resolution }
                            if automated.remove(&resolution.id) =>
                        {
                            let agent = aid.clone();
                            let (_, data) = permissions::log_activity(&event);
                            if permission_db
                                .call(move |db| db.record(&agent, "permission_resolved", data))
                                .await
                                .is_err()
                            {
                                tracing::warn!(agent_id=%aid,"could not record automatic tool decision");
                            }
                            continue;
                        }
                        _ => {}
                    }
                }
                let (kind, mut data) = permissions::log_activity(&event);
                let mut finished_review = None;
                let plan = match &event {
                    pilsner_runtime::PermissionEvent::Requested { request }
                        if matches!(
                            request.provider,
                            pilsner_providers::Provider::Claude
                                | pilsner_providers::Provider::Codex
                        ) =>
                    {
                        if let Some(text) = request.plan_text() {
                            if request.provider == pilsner_providers::Provider::Codex {
                                pending.begin_review(request.id);
                            }
                            reviewed_plans.insert(request.id, (request.provider, text.to_owned()));
                        }
                        None
                    }
                    pilsner_runtime::PermissionEvent::Resolved { resolution } => reviewed_plans
                        .remove(&resolution.id)
                        .map(|(provider, text)| {
                            if provider == pilsner_providers::Provider::Codex {
                                finished_review = Some(resolution.id);
                                data["reviewProvider"] = json!("codex");
                            }
                            text
                        }),
                    _ => None,
                };
                let agent = aid.clone();
                let alerts = permission_alerts.clone();
                pending.update(&event);
                let clear_permission_attention =
                    kind == "permission_resolved" && pending.count() == 0;
                let recorded = permission_db
                    .call(move |db| {
                        let private_plan = plan.is_some();
                        let row = match plan {
                            Some(text) => db.record_claude_plan(&agent, data, &text)?,
                            None => db.record(&agent, kind, data)?,
                        };
                        if kind == "permission_requested" {
                            alerts.permission(db, &agent, &row.at);
                        } else if clear_permission_attention {
                            if db
                                .agent(&agent)
                                .ok()
                                .and_then(|agent| agent.attention_reason)
                                .as_deref()
                                == Some("permission")
                            {
                                let _ =
                                    db.clear_agent_attention(std::slice::from_ref(&agent), &[])?;
                            }
                            // Reconcile directory membership even when the durable marker was
                            // already cleared by a concurrent completion transition.
                            alerts.settled(db, &agent);
                        }
                        Ok(private_plan.then_some(row))
                    })
                    .await;
                match recorded {
                    Ok(Some(row)) => {
                        let _ = permission_events.send(json!(row));
                    }
                    Ok(None) => {}
                    Err(_) => tracing::warn!(agent_id=%aid, "could not record permission activity"),
                }
                if let Some(id) = finished_review {
                    pending.finish_review(id);
                }
                let _ = permission_events.send(permissions::broadcast_event(&aid, &event));
                let _ = permission_events.send(json!({"workspaceChanged":workspace}));
            }
        });
        tokio::spawn(async move {
            if let Err(error) = host.drive(&a.id, &worker, recv).await
                && !*worker.closing.borrow()
            {
                tracing::error!(%error,agent_id=%a.id,"agent execution failed");
                let id = a.id.clone();
                let delivery = host.completion_delivery();
                let alerts = host.attention_updates();
                if let Ok(event) = host
                    .db
                    .call(move |db| {
                        let event =
                            db.record(&id, "failed", json!({"message":error.to_string()}))?;
                        alerts.terminal(db, &event);
                        delivery.settle(db, &id, "failed", false);
                        Ok(event)
                    })
                    .await
                {
                    let _ = host.events.send(json!(event));
                    let _ = host.events.send(json!({"workspaceChanged":a.workspace_id}));
                }
                host.queue_changed(&a.id);
            }
            worker.finished.notify_one();
            let mut workers = host.workers.lock().await;
            if !*worker.closing.borrow()
                && workers
                    .get(&a.id)
                    .is_some_and(|current| Arc::ptr_eq(&current.dispatch, &worker.dispatch))
            {
                workers.remove(&a.id);
            }
        });
        Ok(())
    }

    async fn drive(
        self: &Arc<Self>,
        id: &str,
        worker: &Worker,
        mut events: mpsc::Receiver<RuntimeEvent>,
    ) -> Result<()> {
        let mut shutdown = self.stop.subscribe();
        let mut buffered = deltas::ReadyDeltas::default();
        let mut closing = worker.closing.subscribe();
        let mut cleanup = self.idle_runtime_cleanup.subscribe();
        let mut native_background = worker.runtime.native_background();
        let mut native_jobs = None;
        'dispatch: while !*shutdown.borrow() {
            let dispatch = tokio::select! {
                biased;
                _ = wait_for_close(&mut closing) => return Ok(()),
                dispatch = worker.dispatch.lock() => dispatch,
            };
            if worker.retired.load(Ordering::Acquire) {
                return Ok(());
            }
            let ready = match self.authorized_claim(id, worker).await {
                Ok(ready) => ready,
                Err(error) => {
                    let agent = id.to_owned();
                    let delivery = self.completion_delivery();
                    let alerts = self.attention_updates();
                    let row = self
                        .db
                        .call(move |db| {
                            let event =
                                db.record(&agent, "failed", json!({"message":error.to_string()}))?;
                            alerts.terminal(db, &event);
                            delivery.settle(db, &agent, "failed", false);
                            Ok(event)
                        })
                        .await?;
                    self.grants.clear(id);
                    let _ = self.events.send(json!(row));
                    let _ = self
                        .events
                        .send(json!({"workspaceChanged":worker.scope()["workspaceId"]}));
                    self.queue_changed(id);
                    continue;
                }
            };
            let Some((claim, actor, mut delegation_launch)) = ready else {
                drop(dispatch);
                let mut deadline = Instant::now() + IDLE_RUNTIME_TIMEOUT;
                loop {
                    let enabled = *cleanup.borrow_and_update();
                    tokio::select! {
                        _ = worker.wake.notified() => continue 'dispatch,
                        _ = wait_for_close(&mut closing) => return Ok(()),
                        _ = shutdown.changed() => break 'dispatch,
                        _ = cleanup.changed() => (),
                        Ok(()) = native_background.changed() => {
                            let next = native_background.borrow_and_update();
                            if next.items.is_empty() {
                                native_jobs.take();
                                deadline = Instant::now() + IDLE_RUNTIME_TIMEOUT;
                            } else {
                                let scope = worker.scope();
                                let workspace = scope["workspaceId"].as_str().context("missing workspace")?;
                                native_jobs.get_or_insert_with(|| self.background.native.start(id, workspace, &self.events))
                                    .replace_process(next.generation, &next.items);
                            }
                        },
                        _ = tokio::time::sleep_until(deadline), if enabled && native_jobs.is_none() => {
                            match self.retire_idle_worker(id, worker).await? {
                                IdleRetirement::Retry => continue 'dispatch,
                                IdleRetirement::Disabled => (),
                                IdleRetirement::Finished => return Ok(()),
                            }
                        }
                    }
                }
            };
            let message_id = claim.event.data["clientMessageId"]
                .as_str()
                .context("missing message identity")?
                .to_owned();
            if let Some(marker) = claim.switch_marker {
                let _ = self.events.send(json!(marker));
            }
            let _ = self.events.send(serde_json::to_value(claim.event)?);
            // A client must see the committed prompt before its queue row is removed.
            self.queue_changed(id);
            let scope = worker.scope();
            let _ = self
                .events
                .send(json!({"workspaceChanged":scope["workspaceId"]}));
            if scope["provider"] == "mock"
                && wire::creation::isolated_creation_gate(&self.home, "prompt")
                    .await
                    .is_err()
            {
                const MESSAGE: &str = "Requested mock prompt rejection";
                let agent = id.to_owned();
                let turn = claim.id.clone();
                let alerts = self.attention_updates();
                let delivery = self.completion_delivery();
                let rows = self
                    .db
                    .call(move |db| {
                        let error = db.record(
                            &agent,
                            "handled_assistant_message",
                            json!({"text":format!("[System Error] {MESSAGE}"),"turnId":turn}),
                        )?;
                        let outcome = db.record_turn(
                            &agent,
                            "failed",
                            json!({"message":MESSAGE,"turnId":turn}),
                            false,
                        )?;
                        alerts.terminal(db, &outcome);
                        delivery.settle(db, &agent, "failed", false);
                        Ok([error, outcome])
                    })
                    .await?;
                self.creation_starts.report(&claim.id, false);
                for row in rows {
                    let _ = self.events.send(json!(row));
                }
                let _ = self
                    .events
                    .send(json!({"workspaceChanged":scope["workspaceId"]}));
                self.queue_changed(id);
                continue;
            }
            worker.explicit_stop.store(false, Ordering::Release);
            let recovery = if self.supports_startup_recovery()
                && actor.origin == access::Origin::Local
                && actor.session.is_none()
                && !claim.id.starts_with("restart_")
                && !pilsner_storage::swarm_queue_message(&claim.id)
                && claim.parts.is_empty()
                && claim.parts.sender.is_none()
                && claim.parts.provider_switch.is_none()
                && claim.parts.turn_trigger.is_none()
                && claim.parts.output_schema.is_none()
            {
                self.recovery_stamp(id).await
            } else {
                None
            };
            let mut context = claim.parts.attachments;
            context.retain(|part| part["type"] != "uploaded_file" || part["role"] != "image");
            let prompt = attachments::render(&claim.text, &context)?;
            let prompt = match claim.handoff {
                Some(summary)
                    if !context
                        .iter()
                        .any(|part| part["contextKind"] == "chat_history") =>
                {
                    format!("{summary}\n\n{prompt}")
                }
                _ => prompt,
            };
            let delegated = claim.parts.sender.is_some();
            let prompt = if let Some(sender) = claim.parts.sender {
                agent_sender::render(&sender, &prompt, &message_id)
            } else {
                prompt
            };
            let images = claim
                .parts
                .images
                .into_iter()
                .map(serde_json::from_value)
                .collect::<serde_json::Result<_>>()?;
            let (prompt, schema) = match claim.parts.output_schema {
                Some(schema) => {
                    let prompt =
                        format!("{prompt}\n\nReturn only JSON matching this schema:\n{schema}");
                    let native = self.config.read().await.catalog.enabled_adapter(
                        scope["provider"]
                            .as_str()
                            .context("missing launch provider")?,
                    ) == Some(pilsner_catalog::Adapter::Codex);
                    (prompt, native.then_some(schema))
                }
                None => (prompt, None),
            };
            let _turn_guard = worker
                .policy_authority
                .as_ref()
                .filter(|_| !delegated)
                .map(|authority| authority.bind(&actor));
            let runtime_id = worker
                .runtime
                .send_turn(prompt, images, schema, SendBehavior::Queue)
                .await?;
            if pilsner_storage::swarm_queue_message(&claim.id) {
                *worker.swarm_turn.lock().unwrap() = Some(SwarmTurn {
                    message: claim.id.clone(),
                    runtime_id,
                    interrupt_requested: false,
                });
            }
            self.completion.activate(
                id,
                &claim.id,
                match &claim.parts.turn_trigger {
                    Some(pilsner_storage::TurnTrigger::AgentCompletion { source, .. }) => {
                        Some(source)
                    }
                    _ => None,
                },
            );
            let workspace = scope["workspaceId"].as_str().context("missing workspace")?;
            let mut jobs = None;
            drop(dispatch);
            let mut verify = tokio::time::interval(Duration::from_secs(1));
            verify.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut revoked = false;
            let mut confirmed_interrupt = false;
            let mut observed_external_work = false;
            let mut turn_usage = None;
            let mut footer = wire::TurnFooter::default();
            let provider = scope["provider"]
                .as_str()
                .context("missing launch provider")?;
            loop {
                let ev = tokio::select! {
                    v=buffered.recv(&mut events)=>match v {
                        Some(event) => event,
                        None if *closing.borrow() => return Ok(()),
                        None => anyhow::bail!("provider runtime closed"),
                    },
                    Ok(()) = native_background.changed(), if !revoked => {
                        let next = native_background.borrow_and_update();
                        if next.items.is_empty() {
                            native_jobs.take();
                        } else {
                            native_jobs.get_or_insert_with(|| self.background.native.start(id, workspace, &self.events))
                                .replace_process(next.generation, &next.items);
                        }
                        continue;
                    }
                    _=verify.tick(),if !revoked=>{
                        if actor.check(self.policy.as_ref(),"connect",&Value::Null).is_err(){
                            revoked=true;
                            jobs.take();
                            native_jobs.take();
                            let cancel=worker.runtime.clone();
                            tokio::spawn(async move{let _=cancel.stop().await;});
                        }
                        continue;
                    }
                };
                if let RuntimeEvent::TurnStarted { id: started } = &ev
                    && *started == runtime_id
                {
                    let agent = id.to_owned();
                    let turn = claim.id.clone();
                    let row = self
                        .db
                        .call(move |db| db.record(&agent, "turn_started", json!({"turnId":turn})))
                        .await?;
                    let _ = self.events.send(serde_json::to_value(row)?);
                    self.creation_starts.report(&claim.id, true);
                    continue;
                }
                let RuntimeEvent::Provider {
                    id: event_id,
                    event,
                } = ev
                else {
                    continue;
                };
                if event_id != runtime_id {
                    continue;
                }
                if matches!(&event, ProviderEvent::Native { kind, payload }
                    if kind == pilsner_providers::PROVIDER_CONFIRMED_INTERRUPT && payload.is_null())
                {
                    confirmed_interrupt = true;
                    continue;
                }
                observed_external_work |= matches!(
                    &event,
                    ProviderEvent::BackgroundWork { .. }
                        | ProviderEvent::ChildObserved { .. }
                        | ProviderEvent::MockBackgroundShell { .. }
                );
                let extra = buffered.drain(&mut events, runtime_id, &event);
                if !extra.is_empty() {
                    let agent = id.to_owned();
                    let mut items = Vec::with_capacity(extra.len() + 1);
                    for delta in std::iter::once(event).chain(extra) {
                        let kind = match delta {
                            ProviderEvent::TextDelta { .. } => "text_delta",
                            ProviderEvent::ReasoningDelta { .. } => "reasoning_delta",
                            _ => unreachable!("only adjacent deltas are buffered"),
                        };
                        let mut data = serde_json::to_value(delta)?;
                        data["turnId"] = json!(claim.id);
                        items.push((kind, data));
                    }
                    let rows = self
                        .db
                        .call(move |db| db.record_deltas(&agent, items))
                        .await?;
                    for row in rows {
                        footer.observe(&row, provider);
                        let _ = self.events.send(serde_json::to_value(row)?);
                    }
                    continue;
                }
                if event.is_terminal() {
                    drop(delegation_launch.take());
                    jobs.take();
                    // A failed launch emits a terminal event without TurnStarted.
                    self.creation_starts.report(&claim.id, false);
                }
                let sample = event.usage().as_ref().and_then(crate::usage::agent_usage);
                let kind = match &event {
                    ProviderEvent::MockBackgroundShell { duration_ms } => {
                        if provider == "mock" {
                            self.background.native.start_mock_shell(
                                id,
                                scope["workspaceId"].as_str().context("missing workspace")?,
                                *duration_ms,
                                &self.events,
                            );
                        }
                        continue;
                    }
                    ProviderEvent::BackgroundWork { items } => {
                        if native_background.borrow().generation == 0 && !revoked {
                            jobs.get_or_insert_with(|| {
                                self.background.native.start(id, workspace, &self.events)
                            })
                            .replace(items);
                        }
                        continue;
                    }
                    ProviderEvent::ChildObserved { observation } => {
                        let agent = id.to_owned();
                        let child_provider = provider.to_owned();
                        let observation = serde_json::to_value(observation)?;
                        let changes = self
                            .db
                            .call(move |db| {
                                db.observe_provider_child(&agent, &child_provider, &observation)
                            })
                            .await;
                        match changes {
                            Ok(changes) => {
                                for change in changes {
                                    let _ = self
                                        .events
                                        .send(json!({"providerChild":change,"owner":id}));
                                }
                            }
                            // A refused foreign child must not interrupt its parent's turn.
                            Err(_) => tracing::warn!(agent_id = id, "child observation rejected"),
                        }
                        continue;
                    }
                    ProviderEvent::SessionStarted { .. } => {
                        self.usage_scopes.forget(id);
                        "session_started"
                    }
                    ProviderEvent::TextDelta { .. } => "text_delta",
                    ProviderEvent::ReasoningDelta { .. } => "reasoning_delta",
                    ProviderEvent::Todo { .. } => "todo",
                    ProviderEvent::Warning { .. } => "notification",
                    ProviderEvent::Native { .. } if sample.is_some() => "usage_updated",
                    ProviderEvent::Native { .. } => "native",
                    ProviderEvent::Completed => "completed",
                    ProviderEvent::Cancelled => "cancelled",
                    ProviderEvent::Failed { .. } => "failed",
                };
                let terminal = event.is_terminal();
                // Session binding and terminal outcomes change the row a
                // concurrent settings edit authorizes and compares. Publish
                // them under the same lock as that edit and the next claim.
                let _dispatch_guard = if terminal || kind == "session_started" {
                    tokio::select! {
                        biased;
                        _ = wait_for_close(&mut closing) => None,
                        guard = worker.dispatch.lock() => Some(guard),
                    }
                } else {
                    None
                };
                if terminal {
                    worker.pending.wait_for_review_history().await;
                }
                let exact_swarm_stop = terminal
                    && worker
                        .swarm_turn
                        .lock()
                        .unwrap()
                        .take()
                        .is_some_and(|turn| {
                            turn.message == claim.id
                                && turn.runtime_id == runtime_id
                                && turn.interrupt_requested
                                && !revoked
                                && !worker.explicit_stop.load(Ordering::Acquire)
                                && !*worker.closing.borrow()
                        });
                let replacing = (terminal && worker.replacing.swap(false, Ordering::SeqCst))
                    || (kind == "cancelled" && exact_swarm_stop);
                let agent = id.to_owned();
                let mut data = match event {
                    ProviderEvent::Warning { message } => {
                        json!({"level":"warning","message":message})
                    }
                    event => serde_json::to_value(event)?,
                };
                data["turnId"] = json!(claim.id);
                if let Some(sample) = sample {
                    data["usage"] = sample.clone();
                    turn_usage = Some(sample);
                } else if kind == "completed"
                    && let Some(sample) = turn_usage.take()
                {
                    data["usage"] = sample;
                }
                if kind == "completed" {
                    footer.complete(&mut data, &scope["model"]);
                }
                let delivery = terminal.then(|| self.completion_delivery());
                let alerts = terminal.then(|| self.attention_updates());
                let initial = terminal.then(|| {
                    (
                        scope["workspaceId"].as_str().unwrap_or_default().to_owned(),
                        claim.id.clone(),
                    )
                });
                let recovery = if kind == "cancelled"
                    && confirmed_interrupt
                    && !observed_external_work
                    && worker.shutdown_interrupt.load(Ordering::Acquire)
                    && !worker.explicit_stop.load(Ordering::Acquire)
                    && !revoked
                    && !replacing
                    && worker.pending.count() == 0
                    && !*worker.closing.borrow()
                {
                    recovery.clone()
                } else {
                    None
                };
                let diagnostics = self.db.1.clone();
                let (row, schedule) = self
                    .db
                    .call(move |db| {
                        let mut timing = pilsner_storage::TurnWriteTiming::default();
                        let (row, committed) = if diagnostics.is_some() {
                            let row =
                                db.record_turn_timed(&agent, kind, data, replacing, &mut timing)?;
                            (row, Some(std::time::Instant::now()))
                        } else {
                            (db.record_turn(&agent, kind, data, replacing)?, None)
                        };
                        if let Some((generation, fingerprint)) = recovery
                            && let Some(turn) = row.data["turnId"].as_str()
                        {
                            db.record_startup_recovery(
                                &agent,
                                turn,
                                &generation,
                                &fingerprint,
                                row.seq,
                            )?;
                        }
                        if let Some(alerts) = alerts {
                            alerts.terminal(db, &row);
                        }
                        if let Some(delivery) = delivery {
                            delivery.settle(db, &agent, kind, replacing);
                        }
                        let schedule = initial
                            .map(|(workspace, message)| {
                                db.is_scheduled_turn(&workspace, &agent, &message)
                                    .map(|scheduled| scheduled.then_some(workspace))
                            })
                            .transpose();
                        if let (Some(diagnostics), Some(committed)) = (diagnostics, committed) {
                            diagnostics.turn_write(timing, committed, terminal);
                        }
                        Ok((row, schedule?.flatten()))
                    })
                    .await?;
                footer.observe(&row, provider);
                let _ = self.events.send(serde_json::to_value(row)?);
                if terminal {
                    // An archive issue must not replace the committed provider outcome.
                    if let Some(workspace) = schedule
                        && self.settle_schedule(&actor, &workspace, id).await.is_err()
                    {
                        tracing::warn!(agent_id = id, "scheduled workspace settlement failed");
                    }
                    let _ = self
                        .events
                        .send(json!({"workspaceChanged":scope["workspaceId"]}));
                    self.queue_changed(id);
                    break;
                }
            }
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use pilsner_client::{Auth, Client};
    use std::path::Path;

    async fn wait_until(
        client: &mut Client,
        action: &str,
        args: Value,
        matches: impl Fn(&Value) -> bool,
    ) -> Result<Value> {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let response = client.request(action, args.clone()).await?;
                if matches(&response) {
                    return Ok(response);
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .with_context(|| format!("timed out waiting for {action}"))?
    }

    async fn reload(
        client: &mut Client,
        path: &Path,
        config: &mut Value,
        enabled: bool,
    ) -> Result<()> {
        config["idleRuntimeCleanup"] = json!(enabled);
        fs::write(path, serde_json::to_vec(config)?)?;
        let report = client.request("reload", json!({"details":true})).await?;
        assert_eq!(report["appliedPaths"], json!(["idleRuntimeCleanup"]));
        assert_eq!(report["restartRequiredPaths"], json!([]));
        Ok(())
    }

    #[tokio::test]
    async fn idle_runtime_cleanup_keeps_work_and_resumes_on_reload() -> Result<()> {
        assert!(serde_json::from_value::<Config>(json!({}))?.idle_runtime_cleanup);
        assert_eq!(
            serde_json::to_value(Config::default())?["idleRuntimeCleanup"],
            true
        );

        let directory = tempfile::tempdir()?;
        let home = directory.path().join("home");
        init_home(&home)?;
        let provider =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../providers/tests/provider_fixture.py");
        let config_path = home.join("config.json");
        let mut config = json!({
            "listen":"127.0.0.1:0", "idleRuntimeCleanup":false,
            "providers":{
                "codex":{"command":"python3","args":[provider,"codex"],"probe":false},
                "claude":{"disabled":true}, "copilot":{"disabled":true},
                "opencode":{"disabled":true}, "omp":{"disabled":true}, "pi":{"disabled":true}
            }
        });
        fs::write(&config_path, serde_json::to_vec(&config)?)?;
        let daemon = tokio::spawn(serve(home.clone(), None, None));
        let endpoint = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if let Ok(endpoint) = read_endpoint(&home) {
                    break endpoint;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        let token = fs::read_to_string(home.join("runtime/local-credential"))?;
        let mut client =
            Client::connect(&format!("ws://{}/ws", endpoint.listen), Auth::Local(token)).await?;
        let agent = client
            .request(
                "agent.create",
                json!({
                    "cwd":directory.path(), "provider":"codex", "prompt":"hold"
                }),
            )
            .await?;
        let id = &agent["id"];
        let target = json!({"id":id});
        wait_until(&mut client, "agent.logs", target.clone(), |logs| {
            logs.as_array()
                .is_some_and(|rows| rows.iter().any(|row| row["kind"] == "text_delta"))
        })
        .await?;
        let queued = client
            .request(
                "agent.send",
                json!({"id":id,"prompt":"second","activeTurnBehavior":"queue"}),
            )
            .await?;
        reload(&mut client, &config_path, &mut config, true).await?;
        let elapsed = IDLE_RUNTIME_TIMEOUT + Duration::from_millis(125);
        tokio::time::sleep(elapsed).await;
        assert_eq!(
            client.request("agent.get", target.clone()).await?["status"],
            "running"
        );
        assert_eq!(
            client.request("queue.list", target.clone()).await?[0]["id"],
            queued["messageId"]
        );
        reload(&mut client, &config_path, &mut config, false).await?;
        client
            .request(
                "agent.send",
                json!({"id":id,"prompt":"finish","activeTurnBehavior":"steer"}),
            )
            .await?;
        let completed = wait_until(&mut client, "agent.logs", target.clone(), |logs| {
            logs.as_array().is_some_and(|rows| {
                rows.iter().filter(|row| row["kind"] == "completed").count() == 2
            })
        })
        .await?;
        let rows = completed.as_array().unwrap();
        let starts: Vec<_> = rows
            .iter()
            .filter(|row| row["kind"] == "turn_started")
            .collect();
        assert_eq!(starts.len(), 2);
        let turn = |text: &str| {
            &rows
                .iter()
                .find(|row| row["kind"] == "user_message" && row["data"]["text"] == text)
                .unwrap()["data"]["turnId"]
        };
        assert_eq!(turn("hold"), &starts[0]["data"]["turnId"]);
        assert_eq!(turn("finish"), turn("hold"));
        assert_eq!(turn("second"), &starts[1]["data"]["turnId"]);
        assert_ne!(turn("hold"), turn("second"));
        assert!(rows.iter().any(|row| {
            row["kind"] == "text_delta"
                && row["data"]["text"] == "second"
                && &row["data"]["turnId"] == turn("second")
        }));
        tokio::time::sleep(elapsed).await;
        assert_eq!(
            client.request("daemon.diagnostics", json!({})).await?["runtime"]["agentWorkers"],
            1
        );
        assert_eq!(
            client.request("queue.list", target.clone()).await?,
            json!([])
        );

        reload(&mut client, &config_path, &mut config, true).await?;
        wait_until(&mut client, "daemon.diagnostics", json!({}), |info| {
            info["runtime"]["agentWorkers"] == 0
        })
        .await?;
        assert_eq!(client.request("agent.get", target).await?["status"], "idle");
        client.request("daemon.stop", json!({})).await?;
        tokio::time::timeout(Duration::from_secs(30), daemon).await???;
        Ok(())
    }
}
