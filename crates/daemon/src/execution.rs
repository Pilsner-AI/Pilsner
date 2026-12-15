use super::*;
use pilsner_providers::{LaunchRequest, Provider, ProviderEvent};
use pilsner_runtime::{AgentRuntime, RuntimeEvent, SendBehavior};
use pilsner_storage::Agent;
use tokio::sync::Notify;
#[derive(Clone)]
pub(super) struct Worker {
    pub wake: Arc<Notify>,
    pub runtime: AgentRuntime,
}

impl Host {
    async fn launch_spec(&self, a: &Agent) -> Result<LaunchRequest> {
        let wid = a.workspace_id.clone();
        let ws = self.db.call(move |db| db.workspace(&wid)).await?;
        ensure!(!ws.archived && !a.archived, "archived session");
        let setting = self
            .config
            .read()
            .await
            .providers
            .get(&a.provider)
            .cloned()
            .unwrap_or_default();
        ensure!(!setting.disabled, "provider disabled");
        let adapter = setting.adapter.as_deref().unwrap_or(&a.provider);
        let acp = match adapter {
            "antigravity" => Some(("agy", vec!["acp"])),
            "copilot" => Some(("copilot", vec!["--acp"])),
            "fx" | "hoplite" | "goose" | "hermes" | "muse" => Some((adapter, vec!["acp"])),
            _ => None,
        };
        let provider = if acp.is_some() {
            Provider::Acp
        } else {
            adapter.parse()?
        };
        let mut spec = LaunchRequest::new(provider, ws.cwd, "");
        spec.model = a.model.clone();
        spec.session_id = a.session_id.clone();
        spec.command = setting
            .command
            .or_else(|| acp.as_ref().map(|(cmd, _)| PathBuf::from(cmd)));
        spec.env = setting.env;
        spec.args = if setting.args.is_empty() {
            acp.map(|(_, args)| args.into_iter().map(String::from).collect())
                .unwrap_or_default()
        } else {
            setting.args
        };
        spec.timeout = setting.timeout_seconds.map(Duration::from_secs);
        Ok(spec)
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
        let worker = Worker {
            wake: Arc::new(Notify::new()),
            runtime: AgentRuntime::spawn_durable(template, send),
        };
        workers.insert(a.id.clone(), worker.clone());
        let host = self.clone();
        tokio::spawn(async move {
            if let Err(error) = host.drive(&a.id, worker, recv).await {
                tracing::error!(%error,agent_id=%a.id,"agent execution failed");
                let id = a.id.clone();
                let _ = host
                    .db
                    .call(move |db| db.record(&id, "failed", json!({"message":error.to_string()})))
                    .await;
            }
            host.workers.lock().await.remove(&a.id);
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
