use super::{
    Host, RequestCapabilities, Value, WebSocket, access::Principal, collaboration_role_for, json,
    send, session_frame,
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

pub(super) const SUBSCRIBE: &str = "workspace.agent_graph.subscribe.request";
const MAX_PAGE: u32 = 50;
const LIVE_PAGE: u32 = 8;
const MAX_SUBSCRIPTIONS: usize = 8;

#[derive(Clone)]
struct Entry {
    workspace_id: String,
    run_id: Option<String>,
    cursor: i64,
}

#[derive(Default)]
pub(super) struct Socket {
    entries: HashMap<String, Entry>,
    pending: VecDeque<String>,
}

fn bounded(input: &Value, key: &str, max: usize) -> Result<Option<String>> {
    input
        .get(key)
        .map(|value| {
            let text = value.as_str().context("invalid graph subscription field")?;
            ensure!(
                text.len() <= max && !text.chars().any(char::is_control),
                "invalid graph subscription field"
            );
            Ok(text.to_owned())
        })
        .transpose()
}

fn cursor(sequence: i64) -> String {
    if sequence == 0 {
        String::new()
    } else {
        format!("g1:{sequence}")
    }
}

async fn authorize(
    h: &Arc<Host>,
    actor: &Principal,
    caps: RequestCapabilities,
    entry: &Entry,
) -> Result<()> {
    let mut scope = json!({"type":SUBSCRIBE,"workspaceId":entry.workspace_id});
    if let Some(run) = &entry.run_id {
        scope["runId"] = json!(run);
    }
    actor.check(h.policy.as_ref(), SUBSCRIBE, &scope)?;
    collaboration_role_for(h, actor, caps, &entry.workspace_id).await?;
    Ok(())
}

impl Socket {
    pub(super) async fn subscribe(
        &mut self,
        h: &Arc<Host>,
        actor: &Principal,
        caps: RequestCapabilities,
        request: &Value,
    ) -> Result<Value> {
        ensure!(
            self.entries.len() < MAX_SUBSCRIPTIONS,
            "agent graph subscription limit reached"
        );
        let request_id = bounded(request, "requestId", 256)?
            .filter(|value| !value.is_empty())
            .context("missing graph request ID")?;
        let workspace_id = bounded(request, "workspaceId", 256)?
            .filter(|value| !value.is_empty())
            .context("missing graph workspace ID")?;
        let run_id = bounded(request, "runId", 256)?;
        ensure!(
            run_id.as_ref().is_none_or(|value| !value.is_empty()),
            "invalid graph run ID"
        );
        let after = bounded(request, "after", 1024)?.unwrap_or_default();
        let limit = match request.get("limit") {
            Some(value) => value
                .as_u64()
                .filter(|n| (1..=500).contains(n))
                .context("invalid graph subscription limit")? as u32,
            None => MAX_PAGE,
        }
        .min(MAX_PAGE);
        let mut entry = Entry {
            workspace_id,
            run_id,
            cursor: 0,
        };
        authorize(h, actor, caps, &entry).await?;
        let (after, rows) =
            h.db.call({
                let entry = entry.clone();
                move |db| {
                    db.workspace(&entry.workspace_id)?;
                    let after = db.agent_graph_cursor(
                        &entry.workspace_id,
                        entry.run_id.as_deref(),
                        &after,
                    )?;
                    let rows = db.agent_graph_messages_after(
                        &entry.workspace_id,
                        entry.run_id.as_deref(),
                        after,
                        limit,
                    )?;
                    Ok((after, rows))
                }
            })
            .await?;
        authorize(h, actor, caps, &entry).await?;
        entry.cursor = rows.last().map_or(after, |(sequence, _)| *sequence);
        let id = pilsner_domain::id("graph_sub");
        let payload = json!({
            "requestId":request_id,"subscriptionId":id,"workspaceId":entry.workspace_id,
            "cursor":cursor(entry.cursor),"messages":rows.into_iter().map(|(_,message)|message).collect::<Vec<_>>(),
        });
        self.entries.insert(id.clone(), entry);
        // Catch any committed write between the snapshot and socket registration.
        self.pending.push_back(id);
        Ok(session_frame(
            "workspace.agent_graph.subscribe.response",
            payload,
        ))
    }

    pub(super) fn release(&mut self, id: &str) {
        self.entries.remove(id);
        self.pending.retain(|pending| pending != id);
    }

    pub(super) fn changed(&mut self, workspace_id: Option<&str>) {
        for (id, entry) in &self.entries {
            if workspace_id.is_none_or(|workspace| workspace == entry.workspace_id)
                && !self.pending.contains(id)
            {
                self.pending.push_back(id.clone());
            }
        }
    }

    pub(super) fn pending(&self) -> bool {
        !self.pending.is_empty()
    }

    async fn close(
        &mut self,
        ws: &mut WebSocket,
        id: &str,
        entry: &Entry,
        code: &str,
    ) -> Result<()> {
        self.release(id);
        send(
            ws,
            session_frame(
                "workspace.agent_graph.closed",
                json!({"subscriptionId":id,"workspaceId":entry.workspace_id,"code":code}),
            ),
        )
        .await
    }

    pub(super) async fn drain(
        &mut self,
        h: &Arc<Host>,
        actor: &Principal,
        caps: RequestCapabilities,
        ws: &mut WebSocket,
    ) -> Result<()> {
        let Some(id) = self.pending.pop_front() else {
            return Ok(());
        };
        let Some(entry) = self.entries.get(&id).cloned() else {
            return Ok(());
        };
        if authorize(h, actor, caps, &entry).await.is_err() {
            return self.close(ws, &id, &entry, "access_denied").await;
        }
        let rows =
            h.db.call({
                let entry = entry.clone();
                move |db| {
                    db.workspace(&entry.workspace_id)?;
                    db.agent_graph_messages_after(
                        &entry.workspace_id,
                        entry.run_id.as_deref(),
                        entry.cursor,
                        LIVE_PAGE,
                    )
                }
            })
            .await;
        let Ok(rows) = rows else {
            return self.close(ws, &id, &entry, "unavailable").await;
        };
        let full = rows.len() == LIVE_PAGE as usize;
        for (sequence, message) in rows {
            if authorize(h, actor, caps, &entry).await.is_err() {
                return self.close(ws, &id, &entry, "access_denied").await;
            }
            send(ws, session_frame("workspace.agent_graph.update",
                json!({"subscriptionId":id,"workspaceId":entry.workspace_id,"cursor":cursor(sequence),"message":message}))).await?;
            self.entries
                .get_mut(&id)
                .expect("socket owns graph entry")
                .cursor = sequence;
        }
        if full {
            self.pending.push_back(id);
        }
        Ok(())
    }
}
