//! Manual workspace attention never resolves a provider permission.
use super::{
    Host, WebSocket, directory, session_frame,
    subscriptions::{Subscriptions, deliver},
    timeline,
};
use crate::access::Principal;
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};

const MARK: &str = "workspace.mark_unread.request";
const CLEAR: &str = "workspace.clear_attention.request";
const LEGACY: &str = "clear_agent_attention";
const ALERT: &str = "agent_attention_required";
const TERMINAL: &str = "terminal_attention_required";

impl Subscriptions {
    pub(super) fn wants_terminal_alerts(&self) -> bool {
        self.listeners(TERMINAL)
            .any(|id| self.notification_owners.contains(id))
    }

    pub(super) async fn terminal_attention(
        &self,
        host: &Host,
        principal: &Principal,
        ws: &mut WebSocket,
        socket: &crate::attention::Socket,
        scoped: bool,
        event: &Value,
    ) -> Result<()> {
        if (self.owned && self.listeners(TERMINAL).next().is_none()) || (!self.owned && !scoped) {
            return Ok(());
        }
        let mut payload = json!({"terminalId":event["terminalAttention"],"cwd":event["cwd"],
            "reason":event["reason"], "title":event["title"],"body":event["body"],
            "serverId":host.server_id,"shouldNotify":false});
        if let Some(workspace) = event["workspaceId"].as_str() {
            payload["workspaceId"] = json!(workspace);
            if principal
                .check(host.policy.as_ref(), "fetch_workspace_request", &payload)
                .is_err()
            {
                return Ok(());
            }
            let key = workspace.to_owned();
            if !host
                .db
                .call(move |db| Ok(db.workspace(&key).is_ok_and(|w| !w.archived)))
                .await?
            {
                return Ok(());
            }
        }
        if principal
            .check(host.policy.as_ref(), "terminal.list", &payload)
            .is_err()
        {
            return Ok(());
        }
        let mut selected = socket.selected(event);
        if self.owned {
            for sub in self.listeners(TERMINAL) {
                let notify = selected && self.notification_owners.contains(sub);
                selected &= !notify;
                payload["shouldNotify"] = json!(notify);
                deliver(ws, session_frame(TERMINAL, payload.clone()), sub).await?;
            }
        } else {
            payload["shouldNotify"] = json!(selected);
            deliver(ws, session_frame(TERMINAL, payload), "").await?;
        }
        Ok(())
    }
    pub(super) fn wants_alerts(&self) -> bool {
        self.listeners(ALERT)
            .any(|id| self.notification_owners.contains(id))
    }

    pub(super) async fn attention(
        &self,
        host: &Host,
        principal: &Principal,
        ws: &mut WebSocket,
        socket: &crate::attention::Socket,
        id: &str,
        event: &Value,
    ) -> Result<()> {
        let watching = self
            .timelines
            .values()
            .any(|agents| agents.contains_key(id));
        let standalone = self.owned || self.selective;
        let subscribed = self.listeners(ALERT).next().is_some();
        if !(if self.owned {
            subscribed
        } else {
            watching && (!self.selective || subscribed || !self.explicit_events)
        }) {
            return Ok(());
        }
        let scope = json!({"agentId":id,"workspaceId":event["workspaceId"]});
        if principal
            .check(host.policy.as_ref(), "fetch_agent_request", &scope)
            .is_err()
            || event["reason"] == "permission"
                && principal
                    .check(host.policy.as_ref(), "permission.list", &scope)
                    .is_err()
        {
            return Ok(());
        }
        let mut should_notify = socket.selected(event);
        let mut payload = json!({"agentId":id,"timestamp":event["timestamp"],"reason":event["reason"],"shouldNotify":false});
        if self.owned {
            for sub in self.listeners(ALERT) {
                let notify = should_notify && self.notification_owners.contains(sub);
                should_notify &= !notify;
                payload["shouldNotify"] = json!(notify);
                deliver(ws, session_frame(ALERT, payload.clone()), sub).await?;
            }
        } else if standalone {
            payload["shouldNotify"] = json!(should_notify);
            deliver(ws, session_frame(ALERT, payload), "").await?;
        } else {
            let frame = json!({"agentId":id,"timestamp":event["timestamp"],"event":{
                "type":"attention_required","provider":event["provider"],"reason":event["reason"],
                "timestamp":event["timestamp"],"shouldNotify":should_notify
            }});
            deliver(ws, session_frame("agent_stream", frame), "").await?;
        }
        Ok(())
    }
}

fn targets(input: &Value, batch: bool) -> Option<Vec<String>> {
    let values = match input {
        Value::String(_) => std::slice::from_ref(input),
        Value::Array(a) if batch && a.len() <= 128 => a.as_slice(),
        _ => return None,
    };
    values
        .iter()
        .map(|v| {
            v.as_str()
                .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
                .map(str::to_owned)
        })
        .collect()
}

fn invalid(m: &Value) -> Value {
    session_frame(
        "rpc_error",
        json!({
            "requestId":m["requestId"].as_str().filter(|id|id.len()<=512).unwrap_or_default(),
            "requestType":m["type"],"code":"invalid_request","error":"Invalid attention request"
        }),
    )
}

pub(super) async fn handle(
    h: &Host,
    principal: &Principal,
    m: &Value,
    bytes: usize,
) -> Option<Value> {
    let method = match m["type"].as_str() {
        Some(MARK) => MARK,
        Some(CLEAR) => CLEAR,
        _ => LEGACY,
    };
    let legacy = method == LEGACY;
    let request = &m["requestId"];
    if bytes > 64 * 1024
        || !(request
            .as_str()
            .is_some_and(|id| !id.is_empty() && id.len() <= 512)
            || (legacy && m.get("requestId").is_none()))
    {
        return Some(invalid(m));
    }
    let field = if legacy { "agentId" } else { "workspaceId" };
    let Some(ids) = targets(&m[field], method != MARK) else {
        return Some(invalid(m));
    };
    let protected: Arc<[String]> = directory::attention(h).await.into();
    if legacy {
        // A missing agent invalidates the entire legacy batch without a reply.
        return clear_agents(h, principal, m, ids, protected)
            .await
            .ok()
            .flatten();
    }

    let mut results = Vec::new();
    let mut errors = Vec::new();
    let mut cleared = Vec::new();
    for id in ids {
        let result = change_workspace(h, principal, method, &id, protected.clone()).await;
        let (agents, error) = match result {
            Ok(ids) => (ids, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        if method == MARK {
            return Some(session_frame(
                "workspace.mark_unread.response",
                json!({
                    "requestId":request,"workspaceId":id,"markedAgentId":agents.first(),
                    "success":error.is_none(),"error":error
                }),
            ));
        }
        results.push(json!({"workspaceId":id,"success":error.is_none(),"clearedAgentIds":agents,"error":error}));
        if let Some(error) = error {
            errors.push(error)
        }
        cleared.extend(agents);
    }
    Some(session_frame(
        "workspace.clear_attention.response",
        json!({
            "requestId":request,"workspaceId":m[field],"results":results,"clearedAgentIds":cleared,
            "success":errors.is_empty(),"error":(!errors.is_empty()).then(||errors.join("; "))
        }),
    ))
}

async fn change_workspace(
    h: &Host,
    principal: &Principal,
    method: &'static str,
    id: &str,
    protected: Arc<[String]>,
) -> Result<Vec<String>, String> {
    let key = id.to_owned();
    let policy = h.policy.clone();
    let actor = principal.clone();
    let events = h.events.clone();
    let result =
        h.db.call(move |db| {
            let Ok(workspace) = db.workspace(&key) else {
                return Ok(Err(format!("Workspace not found: {key}")));
            };
            if workspace.archived {
                return Ok(Err(format!("Workspace not found: {key}")));
            }
            let scope =
                json!({"workspaceId":key,"projectId":workspace.project_id,"cwd":workspace.cwd});
            actor.check(policy.as_ref(), method, &scope)?;
            actor.check(policy.as_ref(), "fetch_workspace_request", &scope)?;
            let changes = if method == MARK {
                let Some(agent) = db.mark_workspace_unread(&key, &protected)? else {
                    return Ok(Err(format!(
                        "Workspace has no read agent to mark unread: {key}"
                    )));
                };
                vec![agent]
            } else {
                db.clear_workspace_attention(&key, &protected)?
            };
            if !changes.is_empty() {
                let _ = events.send(json!({"attentionChanged":changes,"workspaceIds":[key]}));
            }
            Ok(Ok(changes))
        })
        .await;
    let agents =
        result.unwrap_or_else(|_| Err("Workspace attention could not be changed".into()))?;
    if method == CLEAR {
        h.clear_terminal_badges(principal, Some(id), None)
            .await
            .map_err(|_| "Terminal attention could not be cleared".to_string())?;
    }
    Ok(agents)
}

async fn clear_agents(
    h: &Host,
    who: &Principal,
    m: &Value,
    ids: Vec<String>,
    protected: Arc<[String]>,
) -> Result<Option<Value>> {
    let policy = h.policy.clone();
    let actor = who.clone();
    let events = h.events.clone();
    let ids =
        h.db.call(move |db| {
            let mut workspaces = BTreeSet::new();
            for id in &ids {
                let agent = db.agent(id)?;
                let w = db.workspace(&agent.workspace_id)?;
                ensure!(!w.archived && !agent.archived, "inactive agent");
                let scope =
                    json!({"agentId":id,"workspaceId":w.id,"projectId":w.project_id,"cwd":w.cwd});
                actor.check(policy.as_ref(), LEGACY, &scope)?;
                actor.check(policy.as_ref(), "fetch_agent_request", &scope)?;
                workspaces.insert(w.id);
            }
            let changed = db.clear_agent_attention(&ids, &protected)?;
            if !changed.is_empty() {
                let _ = events.send(json!({"attentionChanged":changed,"workspaceIds":workspaces}));
            }
            Ok(ids)
        })
        .await?;
    if m.get("requestId").is_none() {
        return Ok(None);
    }
    let live: Vec<_> = {
        let workers = h.workers.lock().await;
        ids.into_iter()
            .filter(|id| workers.contains_key(id))
            .collect()
    };
    let mut agents = Vec::new();
    for id in live {
        who.check(
            h.policy.as_ref(),
            "fetch_agent_request",
            &json!({"agentId":id}),
        )?;
        agents.push(timeline::snapshot_for(h, id).await?);
    }
    Ok(Some(session_frame(
        "clear_agent_attention_response",
        json!({
            "requestId":m["requestId"],"agentId":m["agentId"],"agents":agents
        }),
    )))
}
