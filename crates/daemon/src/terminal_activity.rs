//! A single worker stream feeds workspace badges and physical socket alerts.
use super::*;
use crate::access::Principal;
use pilsner_storage::TerminalPriorities;
use pilsner_terminal::{
    TerminalActivityAttentionReason as Reason, TerminalActivityState as State, TerminalClient,
    TerminalInfo,
};
use std::collections::HashSet;
use tokio::sync::RwLock;

#[derive(Default)]
pub(super) struct Monitor {
    live: RwLock<HashMap<String, TerminalInfo>>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Monitor {
    pub(crate) async fn current(&self, terminal: &str) -> Option<TerminalInfo> {
        self.live.read().await.get(terminal).cloned()
    }

    pub async fn priorities(&self) -> TerminalPriorities {
        let mut priorities = TerminalPriorities::default();
        for info in self.live.read().await.values() {
            if let (Some(workspace), Some(activity)) = (&info.workspace, info.activity) {
                let status = match (activity.state, activity.attention_reason) {
                    (_, Some(Reason::NeedsInput)) => "needs_input",
                    (State::Working, _) => "running",
                    (_, Some(Reason::Finished)) => "attention",
                    _ => continue,
                };
                priorities.add_at(workspace, status, Some(activity.changed_at));
            }
        }
        priorities
    }

    pub async fn shutdown(&self) {
        if let Some(task) = self.task.lock().await.take() {
            task.abort();
            let _ = task.await;
        }
    }

    async fn replace(
        &self,
        rows: HashMap<String, TerminalInfo>,
        events: &broadcast::Sender<Value>,
    ) {
        let changed: HashSet<_> = {
            let mut live = self.live.write().await;
            let old = std::mem::replace(&mut *live, rows);
            live.values()
                .chain(old.values())
                .filter(|row| live.get(&row.id) != old.get(&row.id))
                .filter_map(|row| row.workspace.clone())
                .collect()
        };
        for id in changed {
            let _ = events.send(json!({"workspaceChanged":id}));
        }
    }
}

impl Host {
    pub(super) async fn workspace_live_priorities(&self) -> TerminalPriorities {
        let mut priorities = self.terminal_activity.priorities().await;
        self.completion.add_waits(&mut priorities);
        self.background.native.add_waits(&mut priorities);
        priorities
    }

    pub(super) async fn observe_terminals(&self, client: &TerminalClient) -> Result<()> {
        if !client.supports_terminal_activity() || *self.stop.borrow() {
            return Ok(());
        }
        let monitor = self.terminal_activity.clone();
        let mut guard = self.terminal_activity.task.lock().await;
        if guard.as_ref().is_some_and(|task| !task.is_finished()) {
            return Ok(());
        }
        let mut stream = client.observe_activity().await?;
        let client = client.clone();
        let events = self.events.clone();
        let catalog = self.terminals.clone();
        let presence = self.presence.clone();
        let inventory = |rows: Vec<TerminalInfo>| {
            rows.into_iter()
                .filter(|row| row.exit_code.is_none() && row.activity.is_some())
                .map(|row| (row.id.clone(), row))
                .collect()
        };
        monitor
            .replace(inventory(client.list().await?), &events)
            .await;
        *guard = Some(tokio::spawn(async move {
            loop {
                while let Some(change) = stream.recv().await {
                    let id = change.terminal_id;
                    let previous = monitor.live.read().await.get(&id).cloned();
                    let mut info = match previous.as_ref() {
                        Some(row) => row.clone(),
                        None if change.activity.is_none() => continue,
                        None => {
                            let Ok(rows) = client.list().await else { break };
                            let Some(row) = rows
                                .into_iter()
                                .find(|r| r.id == id && r.exit_code.is_none())
                            else {
                                continue;
                            };
                            row
                        }
                    };
                    if previous
                        .as_ref()
                        .is_some_and(|row| row.activity == change.activity)
                    {
                        continue;
                    }
                    info.workspace = catalog.bound_workspace(&info);
                    info.activity = change.activity;
                    {
                        let mut live = monitor.live.write().await;
                        if info.activity.is_some() {
                            live.insert(id.clone(), info.clone());
                        } else {
                            live.remove(&id);
                        }
                    }
                    if let Some(workspace) = &info.workspace {
                        let _ = events.send(json!({"workspaceChanged":workspace}));
                    }
                    let Some(reason) = info.activity.and_then(|a| a.attention_reason) else {
                        continue;
                    };
                    let name = catalog
                        .metadata(&id)
                        .1
                        .or(info.name)
                        .or_else(|| info.program.file_name()?.to_str().map(str::to_owned))
                        .unwrap_or_else(|| "Terminal".into());
                    let title = match reason {
                        Reason::Finished => "Terminal finished",
                        Reason::NeedsInput => "Terminal needs input",
                    };
                    let recipient = presence.terminal_recipient(&id);
                    let _ = events.send(json!({"terminalAttention":id,"workspaceId":info.workspace,
                        "cwd":info.cwd,"reason":reason,"title":title,"body":name,"recipient":recipient}));
                }
                // Worker lag closes the observation stream. Rehydrate silently; a lost
                // connection is not a new terminal completion.
                tokio::time::sleep(Duration::from_millis(150)).await;
                let Ok(next) = client.observe_activity().await else {
                    break;
                };
                let Ok(rows) = client.list().await else { break };
                stream = next;
                monitor.replace(inventory(rows), &events).await;
            }
            monitor.replace(HashMap::new(), &events).await;
        }));
        Ok(())
    }

    pub(super) async fn clear_terminal_badges(
        &self,
        principal: &Principal,
        workspace: Option<&str>,
        focus: Option<&str>,
    ) -> Result<()> {
        let ids: Vec<_> = self
            .terminal_activity
            .live
            .read()
            .await
            .values()
            .filter_map(|row| {
                let reason = row.activity?.attention_reason?;
                let matches = match (workspace, focus) {
                    (Some(w), None) => {
                        row.workspace.as_deref() == Some(w) && reason == Reason::Finished
                    }
                    (None, Some(id)) => row.id == id,
                    _ => false,
                };
                matches.then(|| row.clone())
            })
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let Some(worker) = self.existing_worker().await? else {
            return Ok(());
        };
        for row in ids {
            let scope = json!({"terminalId":row.id,"workspaceId":row.workspace,"cwd":row.cwd});
            principal.check(self.policy.as_ref(), "terminal.list", &scope)?;
            principal.check(
                self.policy.as_ref(),
                "workspace.clear_attention.request",
                &scope,
            )?;
            if focus.is_some() {
                worker.clear_attention(&row.id).await?;
            } else {
                worker.clear_finished_attention(&row.id).await?;
            }
        }
        Ok(())
    }
}
