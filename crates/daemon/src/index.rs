use super::{Host, Result, ensure, json};
use anyhow::Context;
use pilsner_indexer::{Indexer, Role, TimelineMessage};
use pilsner_storage::{IndexCursor, Store, Workspace};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const INDEX_SLOTS: usize = 8;
const MAX_QUERY: usize = 1024;

#[derive(Default)]
pub(super) struct WorkspaceIndex {
    state: Arc<Mutex<State>>,
    gate: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Default)]
struct State {
    index: Option<Indexer>,
    slots: BTreeMap<String, Slot>,
    clock: u64,
}

struct Slot {
    cwd: PathBuf,
    last: u64,
    cursors: BTreeMap<String, IndexCursor>,
}

pub(super) fn handles_rpc(action: &str) -> bool {
    matches!(
        action,
        "index.search" | "index.quick_open" | "index.conversations" | "index.git"
    )
}

fn wire_operation(kind: &str) -> Option<&'static str> {
    match kind {
        "pilsner.index.search.request" => Some("index.search"),
        "pilsner.index.quick_open.request" => Some("index.quick_open"),
        "pilsner.index.conversations.request" => Some("index.conversations"),
        "pilsner.index.git.request" => Some("index.git"),
        _ => None,
    }
}

impl WorkspaceIndex {
    async fn run<R: Send + 'static>(
        &self,
        op: impl FnOnce(&mut State) -> Result<R> + Send + 'static,
    ) -> Result<R> {
        let lease = self.gate.clone().lock_owned().await;
        let state = self.state.clone();
        tokio::task::spawn_blocking(move || {
            let _lease = lease;
            let mut guard = state
                .lock()
                .map_err(|_| anyhow::anyhow!("workspace index lock failed"))?;
            op(&mut guard)
        })
        .await?
    }

    pub(super) async fn workspace_files_changed(
        &self,
        cwd: PathBuf,
        paths: Vec<PathBuf>,
    ) -> Result<()> {
        self.run(move |state| {
            let Some(index) = &state.index else {
                return Ok(());
            };
            for (id, slot) in &state.slots {
                if slot.cwd == cwd {
                    index.apply_fs_delta(id, &paths)?;
                }
            }
            Ok(())
        })
        .await
    }

    pub(super) async fn evict(&self, id: &str) -> Result<()> {
        let id = id.to_owned();
        self.run(move |state| {
            state.remove(&id);
            Ok(())
        })
        .await
    }
}

impl State {
    fn register(&mut self, workspace: &Workspace, home: &Path) -> Result<()> {
        ensure!(!workspace.archived, "workspace is archived");
        let path = Path::new(&workspace.cwd);
        if self
            .slots
            .get(&workspace.id)
            .is_some_and(|slot| slot.cwd != path)
        {
            self.remove(&workspace.id);
        }
        self.clock = self.clock.saturating_add(1);
        if let Some(slot) = self.slots.get_mut(&workspace.id) {
            slot.last = self.clock;
            return Ok(());
        }
        if self.slots.len() >= INDEX_SLOTS
            && let Some(id) = self
                .slots
                .iter()
                .min_by_key(|(_, slot)| slot.last)
                .map(|(id, _)| id.clone())
        {
            self.remove(&id);
        }
        if self.index.is_none() {
            self.index = Some(Indexer::new()?);
        }
        let excluded = if crate::wire::managed::is_managed(home, workspace) {
            ensure!(path.canonicalize()? == path, "worktree root changed");
            vec![]
        } else {
            vec![home.to_owned()]
        };
        self.index
            .as_ref()
            .expect("index initialized")
            .register_workspace_with_exclusions(&workspace.id, path, &excluded)?;
        self.slots.insert(
            workspace.id.clone(),
            Slot {
                cwd: path.into(),
                last: self.clock,
                cursors: BTreeMap::new(),
            },
        );
        Ok(())
    }

    fn remove(&mut self, id: &str) {
        if self.slots.remove(id).is_some()
            && let Some(index) = &self.index
        {
            index.remove_workspace(id);
        }
    }

    fn replay(&mut self, id: &str, db: &Path) -> Result<()> {
        let slot = self
            .slots
            .get_mut(id)
            .context("workspace index is not registered")?;
        let index = self
            .index
            .as_ref()
            .context("workspace index is not initialized")?;
        let prior: Vec<_> = slot.cursors.values().cloned().collect();
        let batch = Store::index_replay(db, id, &prior)?;
        let mut active: BTreeMap<_, _> = batch
            .active
            .into_iter()
            .map(|c| (c.agent_id.clone(), c))
            .collect();
        for cursor in &prior {
            if active
                .get(&cursor.agent_id)
                .is_none_or(|new| new.epoch != cursor.epoch || new.seq < cursor.seq)
            {
                index.remove_conversation(id, &cursor.agent_id)?;
            }
        }
        for entry in batch.messages {
            let cursor = entry.cursor;
            if !entry.text.trim().is_empty() {
                let epoch = format!("ep-{}-{}", cursor.agent_id, cursor.epoch);
                index.index_timeline_message(
                    id,
                    &cursor.agent_id,
                    TimelineMessage {
                        sequence: cursor.seq.try_into()?,
                        epoch: &epoch,
                        text: &entry.text,
                        role: if entry.user {
                            Role::User
                        } else {
                            Role::Assistant
                        },
                    },
                )?;
            }
            active.insert(cursor.agent_id.clone(), cursor);
        }
        slot.cursors = active;
        Ok(())
    }
}

impl Host {
    pub(super) async fn index_rpc(&self, op: &str, args: &Value) -> Result<Value> {
        ensure!(handles_rpc(op), "unknown workspace index operation");
        let id = super::dispatch::string(args, "workspaceId")?;
        let query = args
            .get("query")
            .map_or(Some(""), Value::as_str)
            .context("index query must be text")?;
        ensure!(query.len() <= MAX_QUERY, "index query is too long");
        let limit = args
            .get("limit")
            .map_or(Some(25), Value::as_u64)
            .filter(|n| (1..=100).contains(n))
            .context("index limit must be 1 through 100")? as usize;
        let workspace = self
            .db
            .call({
                let id = id.clone();
                move |db| db.workspace(&id)
            })
            .await?;
        if workspace.archived {
            self.index.evict(&id).await?;
            anyhow::bail!("workspace is archived");
        }
        let home = self.home.clone();
        let operation = op.to_owned();
        let query = query.to_owned();
        let answer = self
            .index
            .run(move |state| {
                state.register(&workspace, &home)?;
                if operation == "index.conversations" {
                    state.replay(&workspace.id, &home.join("data/pilsner.db"))?;
                }
                let index = state.index.as_ref().expect("registered index");
                let id = &workspace.id;
                Ok(match operation.as_str() {
                    "index.search" => json!(index.search(id, &query, limit)?),
                    "index.quick_open" => json!(index.quick_open(id, &query, limit)?),
                    "index.conversations" => json!(index.search_conversations(id, &query, limit)?),
                    "index.git" => json!(index.git_snapshot(id)?),
                    _ => unreachable!(),
                })
            })
            .await?;
        if self
            .db
            .call({
                let id = id.clone();
                move |db| db.workspace(&id)
            })
            .await?
            .archived
        {
            self.index.evict(&id).await?;
            anyhow::bail!("workspace is archived");
        }
        Ok(answer)
    }

    pub(super) async fn index_wire(&self, msg: &Value) -> Result<Option<Value>> {
        let Some(kind) = msg["type"].as_str() else {
            return Ok(None);
        };
        if let Some(operation) = wire_operation(kind) {
            let name = format!("pilsner.{operation}.response");
            let result = self.index_rpc(operation, msg).await;
            let payload = match result {
                Ok(value) => json!({"requestId":msg["requestId"],"result":value,"error":null}),
                Err(e) => json!({"requestId":msg["requestId"],"result":null,"error":e.to_string()}),
            };
            return Ok(Some(
                json!({"type":"session","message":{"type":name,"payload":payload}}),
            ));
        }
        if kind != "directory_suggestions_request" {
            return Ok(None);
        }
        let empty = || {
            json!({"type":"session","message":{"type":"directory_suggestions_response","payload":{
                "requestId":msg["requestId"],"entries":[],"directories":[],"error":null
            }}})
        };
        let query = msg["query"]
            .as_str()
            .context("directory suggestion query must be text")?;
        ensure!(
            query.len() <= MAX_QUERY,
            "directory suggestion query is too long"
        );
        let cwd = msg["cwd"]
            .as_str()
            .filter(|p| !p.is_empty())
            .map(str::to_owned);
        let workspaces = self
            .db
            .call(move |db| db.index_scopes(cwd.as_deref(), 32))
            .await?;
        let query_path = Path::new(query);
        let mut chosen = workspaces
            .into_iter()
            .filter(|w| !query_path.is_absolute() || query_path.starts_with(&w.cwd))
            .collect::<Vec<_>>();
        chosen.truncate(INDEX_SLOTS);
        if chosen.is_empty() {
            return Ok(Some(empty()));
        }
        let request = msg.clone();
        let home = self.home.clone();
        let reply = self
            .index
            .run(move |state| {
                let mut granted = Vec::new();
                for ws in chosen {
                    if state.register(&ws, &home).is_ok() {
                        granted.push(ws.id);
                    }
                }
                Ok(state
                    .index
                    .as_ref()
                    .and_then(|index| index.handle_wire(&granted, &request)))
            })
            .await?;
        Ok(Some(reply.unwrap_or_else(empty)))
    }
}
