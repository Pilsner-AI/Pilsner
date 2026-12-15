use super::*;
use pilsner_providers::{LaunchRequest, ProviderEvent};
use pilsner_runtime::{AgentRuntime, RuntimeEvent, SendBehavior};
use pilsner_storage::Agent;
use tokio::sync::Notify;
#[derive(Clone)]
pub(super) struct Worker {
    pub wake: Arc<Notify>,
    pub runtime: AgentRuntime,
    pub pending: permissions::Pending,
}

impl Host {
    async fn launch_spec(&self, a: &Agent) -> Result<LaunchRequest> {
        let wid = a.workspace_id.clone();
        let ws = self.db.call(move |db| db.workspace(&wid)).await?;
        ensure!(!ws.archived && !a.archived, "archived session");
        let config = self.config.read().await;
        let timeout = config
            .providers
            .get(&a.provider)
            .and_then(|p| p.timeout_seconds)
            .map(Duration::from_secs);
        config.catalog.launch(
            &a.provider,
            ws.cwd,
            "",
            &pilsner_catalog::LaunchOptions {
                model: a.model.clone(),
                mode_id: a.mode_id.clone(),
                session_id: a.session_id.clone(),
                timeout,
            },
        )
    }

    pub(super) async fn stop_workers(&self) {
        let workers = std::mem::take(&mut *self.workers.lock().await);
        let mut tasks = tokio::task::JoinSet::new();
        for (_, w) in workers {
            tasks.spawn(async move {
                let _ = w.runtime.shutdown().await;
            });
        }
        while tasks.join_next().await.is_some() {}
    }
    pub(super) async fn kick(self: &Arc<Self>, a: Agent) -> Result<()> {
        let mut workers = self.workers.lock().await;
        if let Some(w) = workers.get(&a.id) {
            w.wake.notify_one();
            return Ok(());
        }
        let template = match self.launch_spec(&a).await {
            Ok(t) => t,
            Err(e) => {
                let aid = a.id.clone();
                let message = e.to_string();
                self.db
                    .call(move |db| db.record(&aid, "failed", json!({"message":message})))
                    .await?;
                return Err(e);
            }
        };
        let (send, recv) = mpsc::channel(128);
        let (requests, mut permissions) = mpsc::channel(32);
        let listener = pilsner_runtime::PermissionListener::new(requests, Duration::from_secs(300));
        let worker = Worker {
            pending: Default::default(),
            wake: Arc::new(Notify::new()),
            runtime: AgentRuntime::spawn_durable_with_permissions(template, send, listener),
        };
        workers.insert(a.id.clone(), worker.clone());
        let host = self.clone();
        let permission_events = self.events.clone();
        let pending = worker.pending.clone();
        let aid = a.id.clone();
        tokio::spawn(async move {
            while let Some(event) = permissions.recv().await {
                pending.update(&event);
                let _ = permission_events.send(json!({"agentId":aid,"permission":event}));
            }
        });
        tokio::spawn(async move {
            let wake = worker.wake.clone();
            if let Err(error) = host.drive(&a.id, worker, recv).await {
                tracing::error!(%error,agent_id=%a.id,"agent execution failed");
                let id = a.id.clone();
                let _ = host
                    .db
                    .call(move |db| db.record(&id, "failed", json!({"message":error.to_string()})))
                    .await;
            }
            let mut workers = host.workers.lock().await;
            if workers
                .get(&a.id)
                .is_some_and(|current| Arc::ptr_eq(&current.wake, &wake))
            {
                workers.remove(&a.id);
            }
        });
        Ok(())
    }

    async fn drive(
        &self,
        id: &str,
        worker: Worker,
        mut events: mpsc::Receiver<RuntimeEvent>,
    ) -> Result<()> {
        let mut shutdown = self.stop.subscribe();
        while !*shutdown.borrow() {
            let agent = id.to_owned();
            let Some((prompt, event)) = self.db.call(move |db| db.claim(&agent)).await? else {
                tokio::select! {
                    _=worker.wake.notified()=>continue,
                    _=shutdown.changed()=>break,
                    _=tokio::time::sleep(Duration::from_secs(3600))=>{
                        // Remove the idle worker only if no prompt arrived during the timeout.
                        let mut workers=self.workers.lock().await;
                        let key=id.to_owned();
                        if self.db.call(move|db|Ok(db.pending(&key)?.iter().any(|m|!m.held))).await?{continue}
                        workers.remove(id);
                        return Ok(())
                    }
                }
            };
            let _ = self.events.send(serde_json::to_value(event)?);
            worker.runtime.send(prompt, SendBehavior::Queue).await?;
            loop {
                let ev = events.recv().await.context("provider runtime closed")?;
                let RuntimeEvent::Provider { event, .. } = ev else {
                    continue;
                };
                let kind = match &event {
                    ProviderEvent::SessionStarted { .. } => "session_started",
                    ProviderEvent::TextDelta { .. } => "text_delta",
                    ProviderEvent::ReasoningDelta { .. } => "reasoning_delta",
                    ProviderEvent::Native { .. } => "native",
                    ProviderEvent::Completed => "completed",
                    ProviderEvent::Cancelled => "cancelled",
                    ProviderEvent::Failed { .. } => "failed",
                };
                let terminal = event.is_terminal();
                let agent = id.to_owned();
                let row = self
                    .db
                    .call(move |db| db.record(&agent, kind, serde_json::to_value(event)?))
                    .await?;
                let _ = self.events.send(serde_json::to_value(row)?);
                if terminal {
                    break;
                }
            }
        }
        Ok(())
    }
}
