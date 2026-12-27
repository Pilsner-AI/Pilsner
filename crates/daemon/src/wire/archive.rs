//! Versioned archive heads owned by the requesting physical connection.
use super::*;
use crate::dispatch::string;
use pilsner_storage::ArchiveHead;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};

const LIMIT: usize = 32;
const WORKSPACES: &str = "workspace.archive.sync.request";
const AGENTS: &str = "agent.archive.sync.request";

pub(super) async fn inspect(host: &Host, actor: &access::Principal, id: &str) -> Result<Value> {
    let key = id.to_owned();
    let target = host.db.call(move |db| db.recovery_target(&key)).await?;
    let unavailable = |reason: &str, message: &str| json!({"workspaceId":id,"kind":"unavailable","reason":reason,"message":message});
    let Some((workspace, branch)) = target else {
        return Ok(unavailable("not_found", "Workspace not found"));
    };
    if !workspace.archived {
        return Ok(unavailable("not_archived", "Workspace is already active"));
    }
    let present = tokio::fs::metadata(&workspace.cwd)
        .await
        .is_ok_and(|m| m.is_dir());

    if managed::is_managed(&host.home, &workspace) {
        use crate::workspace_actions::retirement;
        let retained = retirement::destination(&workspace)?;
        if tokio::fs::symlink_metadata(&retained).await.is_ok() {
            if tokio::fs::symlink_metadata(&workspace.cwd).await.is_ok() {
                return Ok(unavailable(
                    "occupied",
                    "The original checkout path is occupied. Both paths were left in place.",
                ));
            }
            if actor.origin != Origin::Local || actor.session.is_some() || host.remote_listener {
                return Ok(unavailable(
                    "local_owner_required",
                    "Restoring a retained checkout requires a local owner.",
                ));
            }
            let project_id = workspace.project_id.clone();
            let root = host
                .db
                .call(move |db| Ok(db.project(&project_id)?.root))
                .await?;
            let home = host.home.clone();
            let candidate = workspace.clone();
            let project_root = Path::new(&root).to_owned();
            let recoverable = tokio::task::spawn_blocking(move || {
                retirement::check_recovery(&home, &candidate, Path::new(&root)).unwrap_or(false)
            })
            .await?;
            if recoverable {
                let live = pilsner_workspaces::execute(&project_root, "worktree.list", Value::Null)
                    .await?;
                let entry = live["worktrees"]
                    .as_array()
                    .and_then(|rows| rows.iter().find(|row| row["worktree"] == json!(retained)));
                if let Some(row) = entry {
                    let branch = row["branch"]
                        .as_str()
                        .and_then(|name| name.strip_prefix("refs/heads/"));
                    return Ok(json!({"kind":"recoverable","workspaceId":workspace.id,
                        "workspaceName":workspace.name,"action":"restore","branch":branch}));
                }
            }
        }
    }
    if !present {
        return Ok(unavailable(
            "missing_directory",
            "The archived workspace directory no longer exists and cannot be recreated.",
        ));
    }
    Ok(
        json!({"kind":"recoverable","workspaceId":id,"workspaceName":workspace.name,"action":"unarchive","branch":branch}),
    )
}

#[derive(Default)]
pub(super) struct Archives(HashMap<String, View>);

struct View {
    workspace: Option<String>,
    revision: i64,
    rows: BTreeMap<String, [u8; 32]>,
}

impl View {
    fn epoch(&self, host: &Host) -> String {
        match &self.workspace {
            Some(id) => format!("{}:agents:{id}", host.archive_epoch),
            None => format!("{}:workspaces", host.archive_epoch),
        }
    }

    fn project(&mut self, head: &ArchiveHead) -> Result<Value> {
        let mut upserts = vec![];
        let mut rows = BTreeMap::new();
        let key = if self.workspace.is_some() {
            "id"
        } else {
            "workspaceId"
        };
        let seq = head.revision;
        for item in &head.items {
            let id = string(item, key)?;
            let hash: [u8; 32] = Sha256::digest(serde_json::to_vec(item)?).into();
            if self.rows.get(&id) != Some(&hash) {
                upserts.push(json!({"seq":seq,"value":item}));
            }
            rows.insert(id, hash);
        }
        let removals = self
            .rows
            .keys()
            .filter(|id| !rows.contains_key(*id))
            .map(|id| json!({"seq":seq,"id":id}))
            .collect::<Vec<_>>();
        self.rows = rows;
        self.revision = seq;
        Ok(json!({"upserts":upserts,"removals":removals,
            "meta":{"hasOlder":head.has_older,"complete":head.complete}}))
    }
}

async fn read(host: &Host, workspace: Option<String>) -> Result<ArchiveHead> {
    host.db
        .call(move |db| db.archive_head(workspace.as_deref()))
        .await
}

impl Archives {
    pub fn handles(kind: &str) -> bool {
        matches!(kind, WORKSPACES | AGENTS)
    }

    pub fn release(&mut self, id: &str) {
        self.0.remove(id);
    }

    pub async fn request(&mut self, h: &Host, principal: &access::Principal, m: &Value) -> Value {
        let kind = m["type"].as_str().unwrap_or_default();
        let payload = match self.sync(h, principal, m, kind).await {
            Ok(v) => v,
            Err(e) => json!({"requestId":m["requestId"],"error":e.to_string()}),
        };
        session_frame(&kind.replace("request", "response"), payload)
    }

    async fn sync(
        &mut self,
        h: &Host,
        principal: &access::Principal,
        m: &Value,
        kind: &str,
    ) -> Result<Value> {
        ensure!(m["args"].is_object(), "missing archive arguments");
        let workspace = if kind == AGENTS {
            Some(string(&m["args"], "workspaceId")?)
        } else {
            None
        };
        let sub = m
            .get("subscribe")
            .map(|s| -> Result<String> {
                ensure!(s.is_object(), "invalid subscription");
                let id = if s.get("subscriptionId").is_some() {
                    string(s, "subscriptionId")?
                } else {
                    pilsner_domain::id("sub")
                };
                ensure!(id.len() <= 256, "invalid subscription id");
                if let Some(view) = self.0.get(&id) {
                    ensure!(view.workspace == workspace, "subscription already in use");
                } else {
                    ensure!(self.0.len() < LIMIT, "archive subscription limit reached");
                }
                Ok(id)
            })
            .transpose()?;
        let head = read(h, workspace.clone()).await?;
        principal.check(h.policy.as_ref(), kind, m)?;
        let mut view = View {
            workspace,
            revision: 0,
            rows: BTreeMap::new(),
        };
        let epoch = view.epoch(h);
        let revision = head.revision;
        let reason = if let Some(sync) = m.get("sync") {
            let after = sync["afterSeq"]
                .as_i64()
                .filter(|n| *n >= 0)
                .context("invalid archive cursor")?;
            if sync["epoch"].as_str().context("invalid archive epoch")? != epoch {
                Some("epoch_changed")
            } else if after != revision {
                Some("cursor_expired")
            } else {
                None
            }
        } else {
            Some("no_cursor")
        };
        let delta = view.project(&head)?;
        let mut reply = json!({"requestId":m["requestId"],"error":null});
        if let Some(reason) = reason {
            reply["sync"] =
                json!({"mode":"snapshot","headSeq":revision,"epoch":epoch,"reason":reason});
            reply["snapshot"] = json!({"items":delta["upserts"],"meta":delta["meta"]});
        } else {
            reply["sync"] = json!({"mode":"changes","headSeq":revision,"epoch":epoch});
            reply["delta"] = json!({"upserts":[],"removals":[]});
        }
        if let Some(id) = sub {
            reply["subscriptionId"] = json!(id);
            self.0.insert(id, view);
        }
        Ok(reply)
    }

    pub async fn update(
        &mut self,
        h: &Host,
        principal: &access::Principal,
        ws: &mut WebSocket,
        workspace: Option<&str>,
    ) -> Result<()> {
        let matching = self
            .0
            .iter()
            .filter(|(_, v)| v.workspace.as_deref() == workspace)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        if matching.is_empty() {
            return Ok(());
        }
        let (method, event, args) = match workspace {
            Some(id) => (AGENTS, "agent.archive.update", json!({"workspaceId":id})),
            None => (WORKSPACES, "workspace.archive.update", json!({})),
        };
        let input = json!({"args":args,"type":method});
        principal.check(h.policy.as_ref(), method, &input)?;
        let head = read(h, workspace.map(str::to_owned)).await?;
        for id in matching {
            let view = self.0.get_mut(&id).context("archive subscription closed")?;
            let prev = view.revision;
            if prev == head.revision {
                continue;
            }
            let delta = view.project(&head)?;
            principal.check(h.policy.as_ref(), method, &input)?;
            subscriptions::deliver(
                ws,
                session_frame(
                    event,
                    json!({
                        "prevSeq":prev,"seq":head.revision,"epoch":view.epoch(h),"event":delta,
                    }),
                ),
                &id,
            )
            .await?;
        }
        Ok(())
    }
}
