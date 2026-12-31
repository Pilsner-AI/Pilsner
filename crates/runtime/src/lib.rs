//! Per-agent execution ownership. Persistence and network observation are caller-owned.
pub mod worker;

use pilsner_providers::{
    LaunchRequest, ProviderControl, ProviderError, ProviderEvent, ProviderJob, ProviderRun, launch,
    launch_with_permissions,
};
pub use pilsner_providers::{
    PermissionChoice, PermissionDecision, PermissionEvent, PermissionId, PermissionKind,
    PermissionListener, PermissionQuestions, PermissionReason, PermissionRequest,
    PermissionResolution, PromptImage,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicU64, Ordering},
};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

const QUEUE_LIMIT: usize = 128;
static BACKGROUND_GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendBehavior {
    Queue,
    Steer,
    Interrupt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPrompt {
    pub id: u64,
    pub prompt: String,
}

struct QueuedPrompt {
    id: u64,
    prompt: String,
    images: Vec<PromptImage>,
    output_schema: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeSnapshot {
    pub active_turn: Option<u64>,
    pub session_id: Option<String>,
    pub held: bool,
    pub queue: Vec<PendingPrompt>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuntimeEvent {
    Queued { id: u64 },
    TurnStarted { id: u64 },
    Steered { id: u64, turn_id: u64 },
    QueueHeld,
    QueueReleased,
    Provider { id: u64, event: ProviderEvent },
}

#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error("agent runtime has shut down")]
    Closed,
    #[error("another turn-control operation is in progress")]
    Busy,
    #[error("agent queue is full")]
    QueueFull,
    #[error(transparent)]
    Provider(#[from] ProviderError),
}

#[derive(Clone)]
pub struct AgentRuntime {
    background: watch::Receiver<BackgroundWork>,
    commands: mpsc::Sender<Command>,
    events: broadcast::Sender<RuntimeEvent>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackgroundWork {
    pub generation: u64,
    pub items: Vec<ProviderJob>,
}

enum Command {
    StopNativeJob {
        generation: u64,
        job: String,
        reply: oneshot::Sender<Result<(), ProviderError>>,
    },
    SteerActive(String, oneshot::Sender<Result<bool, RuntimeError>>),
    Send {
        prompt: String,
        images: Vec<PromptImage>,
        output_schema: Option<serde_json::Value>,
        behavior: SendBehavior,
        reply: oneshot::Sender<Result<u64, RuntimeError>>,
    },
    Stop(oneshot::Sender<Result<bool, RuntimeError>>),
    InterruptExact(u64, oneshot::Sender<Result<bool, RuntimeError>>),
    Permission {
        id: PermissionId,
        decision: PermissionDecision,
        reply: oneshot::Sender<Result<(), RuntimeError>>,
    },
    RebindIdle(
        Box<LaunchRequest>,
        bool,
        oneshot::Sender<Result<(), RuntimeError>>,
    ),
    Snapshot(oneshot::Sender<RuntimeSnapshot>),
    Shutdown(oneshot::Sender<()>),
}

enum InFlight {
    SteerActive(oneshot::Sender<Result<bool, RuntimeError>>),
    Steer {
        item: QueuedPrompt,
        reply: oneshot::Sender<Result<u64, RuntimeError>>,
    },
    Replace {
        item: QueuedPrompt,
        reply: oneshot::Sender<Result<u64, RuntimeError>>,
    },
    Stop {
        reply: oneshot::Sender<Result<bool, RuntimeError>>,
    },
    InterruptExact(oneshot::Sender<Result<bool, RuntimeError>>),
}

struct Active {
    id: u64,
    control: ProviderControl,
    events: mpsc::Receiver<ProviderEvent>,
    action: Option<InFlight>,
    terminal: Option<ProviderEvent>,
    native_work: bool,
}

struct Actor {
    template: LaunchRequest,
    active: Option<Active>,
    parked: Option<ProviderRun>,
    background: watch::Sender<BackgroundWork>,
    queue: VecDeque<QueuedPrompt>,
    replacement: Option<QueuedPrompt>,
    held: bool,
    next_id: u64,
    events: broadcast::Sender<RuntimeEvent>,
    sink: Option<mpsc::Sender<RuntimeEvent>>,
    permissions: Option<PermissionListener>,
}

impl AgentRuntime {
    pub fn spawn(template: LaunchRequest) -> Self {
        Self::start_actor(template, None, None)
    }

    /// Process events in order and wait for the durable consumer to accept each event.
    pub fn spawn_durable(template: LaunchRequest, sink: mpsc::Sender<RuntimeEvent>) -> Self {
        Self::start_actor(template, Some(sink), None)
    }

    pub fn spawn_with_permissions(template: LaunchRequest, listener: PermissionListener) -> Self {
        Self::start_actor(template, None, Some(listener))
    }

    pub fn spawn_durable_with_permissions(
        template: LaunchRequest,
        sink: mpsc::Sender<RuntimeEvent>,
        listener: PermissionListener,
    ) -> Self {
        Self::start_actor(template, Some(sink), Some(listener))
    }

    fn start_actor(
        mut template: LaunchRequest,
        sink: Option<mpsc::Sender<RuntimeEvent>>,
        permissions: Option<PermissionListener>,
    ) -> Self {
        let (commands, command_rx) = mpsc::channel(64);
        let (events, _) = broadcast::channel(512);
        template.images.clear();
        template.output_schema = None;
        let (background_tx, background) = watch::channel(BackgroundWork::default());
        let actor = Actor {
            template,
            active: None,
            parked: None,
            background: background_tx,
            queue: VecDeque::new(),
            replacement: None,
            held: false,
            next_id: 1,
            events: events.clone(),
            sink,
            permissions,
        };
        tokio::spawn(actor.run(command_rx));
        Self {
            commands,
            events,
            background,
        }
    }

    pub fn native_background(&self) -> watch::Receiver<BackgroundWork> {
        self.background.clone()
    }

    pub async fn stop_native_job(&self, generation: u64, job: String) -> Result<(), ProviderError> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::StopNativeJob {
                generation,
                job,
                reply,
            })
            .await
            .map_err(|_| ProviderError::Closed)?;
        result.await.map_err(|_| ProviderError::Closed)?
    }

    pub fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
        self.events.subscribe()
    }

    pub async fn send(&self, prompt: String, behavior: SendBehavior) -> Result<u64, RuntimeError> {
        self.send_with_images(prompt, Vec::new(), behavior).await
    }

    pub async fn send_with_images(
        &self,
        prompt: String,
        images: Vec<PromptImage>,
        behavior: SendBehavior,
    ) -> Result<u64, RuntimeError> {
        self.send_turn(prompt, images, None, behavior).await
    }

    pub async fn send_turn(
        &self,
        prompt: String,
        images: Vec<PromptImage>,
        output_schema: Option<serde_json::Value>,
        behavior: SendBehavior,
    ) -> Result<u64, RuntimeError> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::Send {
                prompt,
                images,
                output_schema,
                behavior,
                reply,
            })
            .await
            .map_err(|_| RuntimeError::Closed)?;
        result.await.map_err(|_| RuntimeError::Closed)?
    }

    /// Attempt only an in-turn delivery. An external durable queue owns all
    /// fallback work. False means no guidance was applied, never a new turn.
    pub async fn steer_active(&self, prompt: String) -> Result<bool, RuntimeError> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::SteerActive(prompt, reply))
            .await
            .map_err(|_| RuntimeError::Closed)?;
        result.await.map_err(|_| RuntimeError::Closed)?
    }

    pub async fn stop(&self) -> Result<bool, RuntimeError> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::Stop(reply))
            .await
            .map_err(|_| RuntimeError::Closed)?;
        result.await.map_err(|_| RuntimeError::Closed)?
    }

    /// Refuse stale runtime IDs and never hold or release queued work.
    pub async fn interrupt_exact(&self, id: u64) -> Result<bool, RuntimeError> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::InterruptExact(id, reply))
            .await
            .map_err(|_| RuntimeError::Closed)?;
        result.await.map_err(|_| RuntimeError::Closed)?
    }

    pub async fn resolve_permission(
        &self,
        id: PermissionId,
        decision: impl Into<PermissionDecision>,
    ) -> Result<(), RuntimeError> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::Permission {
                id,
                decision: decision.into(),
                reply,
            })
            .await
            .map_err(|_| RuntimeError::Closed)?;
        result.await.map_err(|_| RuntimeError::Closed)?
    }

    /// Replace the launch template when no turn is active or waiting.
    ///
    /// Future sends supply their own prompt and images. Only the session specified
    /// by the new request carries forward.
    pub async fn rebind_idle(&self, request: LaunchRequest) -> Result<(), RuntimeError> {
        self.rebind_idle_inner(request, false).await
    }

    pub async fn rebind_idle_preserving_jobs(
        &self,
        request: LaunchRequest,
    ) -> Result<(), RuntimeError> {
        self.rebind_idle_inner(request, true).await
    }

    async fn rebind_idle_inner(
        &self,
        request: LaunchRequest,
        preserve_jobs: bool,
    ) -> Result<(), RuntimeError> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::RebindIdle(Box::new(request), preserve_jobs, reply))
            .await
            .map_err(|_| RuntimeError::Closed)?;
        result.await.map_err(|_| RuntimeError::Closed)?
    }

    pub async fn snapshot(&self) -> Result<RuntimeSnapshot, RuntimeError> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::Snapshot(reply))
            .await
            .map_err(|_| RuntimeError::Closed)?;
        result.await.map_err(|_| RuntimeError::Closed)
    }

    pub async fn shutdown(&self) -> Result<(), RuntimeError> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::Shutdown(reply))
            .await
            .map_err(|_| RuntimeError::Closed)?;
        result.await.map_err(|_| RuntimeError::Closed)
    }
}

impl Actor {
    async fn emit(&self, event: RuntimeEvent) {
        if let Some(sink) = &self.sink
            && sink.send(event.clone()).await.is_err()
        {
            return;
        }
        let _ = self.events.send(event);
    }

    async fn set_held(&mut self, held: bool) {
        if self.held != held {
            self.held = held;
            self.emit(if held {
                RuntimeEvent::QueueHeld
            } else {
                RuntimeEvent::QueueReleased
            })
            .await;
        }
    }

    async fn enqueue(&mut self, item: QueuedPrompt) -> Result<u64, RuntimeError> {
        if self.queue.len() >= QUEUE_LIMIT {
            return Err(RuntimeError::QueueFull);
        }
        let id = item.id;
        self.queue.push_back(item);
        self.emit(RuntimeEvent::Queued { id }).await;
        Ok(id)
    }

    fn rebind_idle(
        &mut self,
        mut request: LaunchRequest,
        preserve_jobs: bool,
    ) -> Result<(), RuntimeError> {
        if self.active.is_some() || self.replacement.is_some() || !self.queue.is_empty() {
            return Err(RuntimeError::Busy);
        }
        request.prompt = String::new();
        request.images = Vec::new();
        request.output_schema = None;
        let old = &self.template;
        let same_background = request.retain_native_background
            && old.retain_native_background
            && request.provider == old.provider
            && request.cwd == old.cwd
            && request.session_id == old.session_id
            && request.command == old.command
            && request.args == old.args
            && request.env == old.env
            && request.model == old.model
            && request.codex_plan_mode == old.codex_plan_mode
            && request.codex_service_tier == old.codex_service_tier
            && request.system_prompt == old.system_prompt
            && request.thinking_option_id == old.thinking_option_id
            && request.timeout == old.timeout
            && request.mcp_servers == old.mcp_servers
            && request.native_approval == old.native_approval
            && request.bundled_mcp_server == old.bundled_mcp_server;
        if !same_background {
            if preserve_jobs && !self.background.borrow().items.is_empty() {
                return Err(RuntimeError::Busy);
            }
            self.parked = None;
            self.update_background(0, Vec::new());
        }
        self.template = request;
        Ok(())
    }

    fn snapshot(&self) -> RuntimeSnapshot {
        RuntimeSnapshot {
            active_turn: self.active.as_ref().map(|active| active.id),
            session_id: self.template.session_id.clone(),
            held: self.held,
            queue: self
                .queue
                .iter()
                .map(|item| PendingPrompt {
                    id: item.id,
                    prompt: item.prompt.clone(),
                })
                .collect(),
        }
    }

    fn update_background(&self, generation: u64, items: Vec<ProviderJob>) {
        self.background.send_if_modified(|current| {
            let next = BackgroundWork { generation, items };
            if *current == next {
                return false;
            }
            *current = next;
            true
        });
    }

    async fn start(&mut self, item: QueuedPrompt) -> Result<(), ProviderError> {
        let mut request = self.template.clone();
        if let Some(fixture) = self.template.mock_fixture.as_mut() {
            fixture.advance();
        }
        request.prompt = item.prompt;
        request.images = item.images;
        request.output_schema = item.output_schema;
        if request.provider == pilsner_providers::Provider::Codex
            && (!request.images.is_empty() || request.output_schema.is_some())
        {
            self.parked = None;
            self.update_background(0, Vec::new());
        }
        let (started, reuse) = match self.parked.take() {
            Some(run) => {
                // A closed channel may also mean stdin failed while writing.
                // Do not replay a prompt that could already have reached the provider.
                match run
                    .control
                    .continue_background(request.prompt, request.images)
                    .await
                {
                    Ok(()) => (Ok(run), true),
                    Err(error) => (Err(error), false),
                }
            }
            None => (
                if let Some(listener) = &self.permissions {
                    launch_with_permissions(request, listener.clone()).await
                } else {
                    launch(request).await
                },
                false,
            ),
        };
        if !reuse && self.template.retain_native_background {
            self.update_background(
                BACKGROUND_GENERATION.fetch_add(1, Ordering::Relaxed),
                Vec::new(),
            );
        }
        match started {
            Ok(ProviderRun { events, control }) => {
                self.active = Some(Active {
                    id: item.id,
                    control,
                    events,
                    action: None,
                    terminal: None,
                    native_work: false,
                });
                self.emit(RuntimeEvent::TurnStarted { id: item.id }).await;
                Ok(())
            }
            Err(err) => {
                self.emit(RuntimeEvent::Provider {
                    id: item.id,
                    event: ProviderEvent::Failed {
                        message: err.to_string(),
                    },
                })
                .await;
                self.set_held(true).await;
                Err(err)
            }
        }
    }

    async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        let (done, mut results) = mpsc::channel(4);
        loop {
            if self.sink.as_ref().is_some_and(mpsc::Sender::is_closed) {
                self.close().await;
                return;
            }
            if self.active.is_none()
                && let Some(item) = self.replacement.take().or_else(|| {
                    if self.held {
                        None
                    } else {
                        self.queue.pop_front()
                    }
                })
            {
                let _ = self.start(item).await;
            }
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Command::Send { prompt, images, output_schema, behavior, reply }) => self.send(prompt, images, output_schema, behavior, reply, &done).await,
                    Some(Command::SteerActive(prompt,reply)) => {
                        if let Some(turn)=self.active.as_mut().filter(|t|t.action.is_none() && t.terminal.is_none()){
                            let control=turn.control.clone();
                            let id=turn.id;
                            turn.action=Some(InFlight::SteerActive(reply));
                            let done=done.clone();
                            tokio::spawn(async move {
                                let _=done.send((id,control.steer(prompt).await)).await;
                            });
                        } else {
                            let _=reply.send(Ok(false));
                        }
                    },
                    Some(Command::Stop(reply)) => self.stop(reply, &done).await,
                    Some(Command::InterruptExact(expected, reply)) => {
                        if self.parked.is_none() && self.background.borrow().items.is_empty()
                            && let Some(active) = self.active.as_mut().filter(|active| {
                                active.id == expected && !active.native_work && active.action.is_none() && active.terminal.is_none()
                            })
                        {
                            let control = active.control.clone();
                            active.action = Some(InFlight::InterruptExact(reply));
                            let done = done.clone();
                            tokio::spawn(async move { let _ = done.send((expected, control.interrupt_exact().await)).await; });
                        } else {
                            let _ = reply.send(Ok(false));
                        }
                    }
                    Some(Command::StopNativeJob { generation, job, reply }) => {
                        let permitted = {
                            let state = self.background.borrow();
                            state.generation == generation && state.items.iter().any(|row| row.id == job)
                        };
                        let control = self.active.as_ref().map(|turn| &turn.control)
                            .or_else(|| self.parked.as_ref().map(|run| &run.control));
                        if let Some(control) = control.filter(|_| permitted).cloned() {
                            tokio::spawn(async move { let _ = reply.send(control.stop_native_job(job).await); });
                        } else {
                            let _ = reply.send(Err(ProviderError::Closed));
                        }
                    }
                    Some(Command::Permission { id, decision, reply }) => {
                        if let Some(active) = self.active.as_ref().filter(|active| {
                            active.terminal.is_none()
                                && !matches!(active.action, Some(InFlight::Stop { .. } | InFlight::Replace { .. } | InFlight::InterruptExact(_)))
                        }) {
                            let control = active.control.clone();
                            tokio::spawn(async move {
                                let result = control.resolve_permission(id, decision).await;
                                let _ = reply.send(result.map_err(RuntimeError::from));
                            });
                        } else {
                            let _ = reply.send(Err(ProviderError::UnknownPermission.into()));
                        }
                    },
                    Some(Command::RebindIdle(request, preserve_jobs, reply)) => {
                        let _ = reply.send(self.rebind_idle(*request, preserve_jobs));
                    }
                    Some(Command::Snapshot(reply)) => { let _ = reply.send(self.snapshot()); }
                    Some(Command::Shutdown(reply)) => {
                        self.close().await;
                        let _ = reply.send(());
                        return;
                    }
                    None => { self.close().await; return; }
                },
                event = async { self.parked.as_mut().expect("guarded").events.recv().await }, if self.parked.is_some() => {
                    if let Some(ProviderEvent::BackgroundWork { items }) = event {
                        if items.is_empty() && self.template.provider == pilsner_providers::Provider::OpenCode {
                            // Only the owner can retire the service: a prompt may have
                            // claimed this run before the empty update was consumed.
                            self.parked = None;
                            self.update_background(0, items);
                        } else {
                            let generation = self.background.borrow().generation;
                            self.update_background(generation, items);
                        }
                    } else if event.is_none() || event.is_some_and(|event| event.is_terminal()) {
                        self.parked = None;
                        self.update_background(0, Vec::new());
                    }
                },
                result = results.recv() => if let Some((id, result)) = result { self.on_control(id, result).await; },
                event = async { self.active.as_mut().expect("guarded").events.recv().await }, if self.active.as_ref().is_some_and(|turn| turn.terminal.is_none()) => {
                    self.on_event(event.unwrap_or_else(|| ProviderEvent::Failed { message: "provider event stream closed before a terminal event".into() })).await;
                },
            }
        }
    }

    async fn send(
        &mut self,
        prompt: String,
        images: Vec<PromptImage>,
        output_schema: Option<serde_json::Value>,
        behavior: SendBehavior,
        reply: oneshot::Sender<Result<u64, RuntimeError>>,
        done: &mpsc::Sender<(u64, Result<(), ProviderError>)>,
    ) {
        if let Err(error) = self.template.provider.validate_prompt_images(&images) {
            let _ = reply.send(Err(error.into()));
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        let item = QueuedPrompt {
            id,
            prompt,
            images,
            output_schema,
        };
        if behavior == SendBehavior::Queue
            || (behavior == SendBehavior::Steer
                && (!item.images.is_empty() || item.output_schema.is_some()))
        {
            let result = self.enqueue(item).await;
            if result.is_ok() {
                self.set_held(false).await;
            }
            let _ = reply.send(result);
            return;
        }
        let Some(active) = self.active.as_mut() else {
            let result = self
                .start(item)
                .await
                .map(|()| id)
                .map_err(RuntimeError::from);
            if result.is_ok() {
                self.set_held(false).await;
            }
            let _ = reply.send(result);
            return;
        };
        if active.action.is_some() {
            let _ = reply.send(Err(RuntimeError::Busy));
            return;
        }
        let control = active.control.clone();
        let turn_id = active.id;
        let done = done.clone();
        let steer = if behavior == SendBehavior::Steer {
            Some(item.prompt.clone())
        } else {
            None
        };
        active.action = Some(if behavior == SendBehavior::Steer {
            InFlight::Steer { item, reply }
        } else {
            InFlight::Replace { item, reply }
        });
        tokio::spawn(async move {
            let result = match steer {
                Some(prompt) => control.steer(prompt).await,
                None => control.cancel().await,
            };
            let _ = done.send((turn_id, result)).await;
        });
    }

    async fn stop(
        &mut self,
        reply: oneshot::Sender<Result<bool, RuntimeError>>,
        done: &mpsc::Sender<(u64, Result<(), ProviderError>)>,
    ) {
        let Some(active) = self.active.as_mut() else {
            let _ = reply.send(Ok(false));
            return;
        };
        if active.action.is_some() {
            let _ = reply.send(Err(RuntimeError::Busy));
            return;
        }
        active.action = Some(InFlight::Stop { reply });
        let control = active.control.clone();
        let id = active.id;
        let done = done.clone();
        self.set_held(true).await;
        tokio::spawn(async move {
            let _ = done.send((id, control.cancel().await)).await;
        });
    }

    async fn on_control(&mut self, turn_id: u64, result: Result<(), ProviderError>) {
        let Some(active) = self.active.as_mut().filter(|active| active.id == turn_id) else {
            return;
        };
        let terminal = active.terminal.take();
        let Some(action) = active.action.take() else {
            return;
        };
        match action {
            InFlight::SteerActive(reply) => {
                let _ = reply.send(match result {
                    Ok(()) => Ok(true),
                    Err(ProviderError::Unsupported(_) | ProviderError::Protocol(_)) => Ok(false),
                    Err(error) => Err(error.into()),
                });
            }
            InFlight::Steer { item, reply } => {
                let response = if result.is_ok() {
                    self.emit(RuntimeEvent::Steered {
                        id: item.id,
                        turn_id,
                    })
                    .await;
                    Ok(item.id)
                } else if matches!(
                    &result,
                    Err(ProviderError::Unsupported(_) | ProviderError::Protocol(_))
                ) {
                    self.enqueue(item).await
                } else {
                    result.map(|()| item.id).map_err(RuntimeError::from)
                };
                if response.is_ok() {
                    self.set_held(false).await;
                }
                let _ = reply.send(response);
            }
            InFlight::Replace { item, reply } => {
                let result = if terminal.is_some() { Ok(()) } else { result };
                let response = match result {
                    Ok(()) => {
                        let id = item.id;
                        self.replacement = Some(item);
                        self.set_held(false).await;
                        Ok(id)
                    }
                    Err(err) => Err(RuntimeError::from(err)),
                };
                let _ = reply.send(response);
            }
            InFlight::Stop { reply } => {
                let response = if let Some(event) = &terminal {
                    Ok(matches!(event, ProviderEvent::Cancelled))
                } else {
                    result.map(|()| true).map_err(RuntimeError::from)
                };
                let _ = reply.send(response);
            }
            InFlight::InterruptExact(reply) => {
                let _ = reply.send(match result {
                    Ok(()) => Ok(terminal
                        .as_ref()
                        .is_none_or(|event| *event == ProviderEvent::Cancelled)),
                    Err(ProviderError::Unsupported(_) | ProviderError::Closed) => Ok(false),
                    Err(error) => Err(error.into()),
                });
            }
        }
        if let Some(event) = terminal {
            self.finish_active(turn_id, event).await;
        }
    }

    async fn on_event(&mut self, event: ProviderEvent) {
        if self.template.retain_native_background
            && let ProviderEvent::BackgroundWork { items } = &event
        {
            let generation = self.background.borrow().generation;
            self.update_background(generation, items.clone());
        }
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let id = active.id;
        active.native_work |= matches!(&event, ProviderEvent::BackgroundWork { items } if !items.is_empty())
            || matches!(&event, ProviderEvent::MockBackgroundShell { .. });
        if let ProviderEvent::SessionStarted { session_id } = &event {
            self.template.session_id = Some(session_id.clone());
        }
        if event.is_terminal() {
            // A successful steer must not be requeued if its reply and the
            // terminal event become runnable in the same actor iteration.
            if active.action.is_some() {
                active.terminal = Some(event);
            } else {
                self.finish_active(id, event).await;
            }
        } else {
            self.emit(RuntimeEvent::Provider { id, event }).await;
        }
    }

    async fn finish_active(&mut self, id: u64, event: ProviderEvent) {
        let active = self.active.take();
        if self.template.retain_native_background
            && !self.background.borrow().items.is_empty()
            && matches!(&event, ProviderEvent::Completed | ProviderEvent::Cancelled)
            && let Some(Active {
                events, control, ..
            }) = active
            && !events.is_closed()
        {
            self.parked = Some(ProviderRun { events, control });
        } else if self.template.retain_native_background {
            self.update_background(0, Vec::new());
        }
        self.emit(RuntimeEvent::Provider { id, event }).await;
    }

    async fn close(mut self) {
        self.parked = None;
        self.update_background(0, Vec::new());
        if let Some(mut active) = self.active.take() {
            if let Some(event) = active.terminal.take() {
                self.emit(RuntimeEvent::Provider {
                    id: active.id,
                    event,
                })
                .await;
                return;
            }
            let stop = active.control.cancel();
            tokio::pin!(stop);
            let mut requested = false;
            loop {
                tokio::select! {
                    _ = &mut stop, if !requested => requested = true,
                    event = active.events.recv() => {
                        let Some(event) = event else { return };
                        let terminal = event.is_terminal();
                        self.emit(RuntimeEvent::Provider { id: active.id, event }).await;
                        // The provider reports a terminal event only after
                        // reaping the child. Its cancel reply may come earlier.
                        if terminal { return; }
                    }
                }
            }
        }
    }
}
