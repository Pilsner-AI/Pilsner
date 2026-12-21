//! Read live provider-owned conversations without opening a native session.
use super::{Host, WebSocket, session_frame, subscriptions};
use crate::{access::Principal, password};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) const LIST: &str = "agent.provider_subagents.list.request";
pub(super) const HISTORY: &str = "agent.provider_subagents.timeline.get.request";
const UPDATE: &str = "agent.provider_subagents.update";

fn check(
    host: &Host,
    actor: &Principal,
    lease: Option<&password::Lease>,
    method: &str,
    binding: &Value,
) -> Result<()> {
    ensure!(!*host.stop.borrow(), "Stopping");
    if let Some(lease) = lease {
        ensure!(matches!(lease.has_changed(), Ok(false)), "Access changed");
    }
    actor.check(host.policy.as_ref(), "connect", &Value::Null)?;
    for action in [
        method,
        "workspace.get",
        "agent.get",
        "fetch_agent_timeline_request",
    ] {
        actor.check(host.policy.as_ref(), action, binding)?;
    }
    Ok(())
}

async fn resolve(host: &Host, parent: &str) -> Result<Value> {
    ensure!(!parent.is_empty() && parent.len() <= 256, "Invalid parent");
    let parent = parent.to_owned();
    host.db
        .call(move |db| {
            let agent = db.agent(&parent)?;
            Ok(
                json!({"id":parent, "agentId":parent, "parentAgentId":parent,
            "workspaceId":agent.workspace_id, "provider":agent.provider, "model":agent.model}),
            )
        })
        .await
}

pub(super) fn refused(request: &Value, reason: &str) -> Value {
    let id = request["requestId"].as_str().unwrap_or_default();
    let parent = request["parentAgentId"].as_str().unwrap_or_default();
    if request["type"] == LIST {
        session_frame(
            "agent.provider_subagents.list.response",
            json!({
                "requestId":id,"parentAgentId":parent,"subagents":[],"error":reason,
            }),
        )
    } else {
        let direction = match request["direction"].as_str() {
            Some("before") => "before",
            Some("after") => "after",
            None if request["cursor"].is_object() => "after",
            _ => "tail",
        };
        session_frame(
            "agent.provider_subagents.timeline.get.response",
            json!({
                "requestId":id,"parentAgentId":parent,"subagentId":request["subagentId"].as_str().unwrap_or_default(),
                "provider":null,"direction":direction,"epoch":"","reset":false,"staleCursor":false,
                "gap":false,"window":{"minSeq":0,"maxSeq":0,"nextSeq":0},
                "hasOlder":false,"hasNewer":false,"rows":[],"error":reason,
            }),
        )
    }
}

pub(super) async fn reply(
    host: Arc<Host>,
    actor: Principal,
    lease: Option<password::Lease>,
    request: Value,
) -> Value {
    let result: Result<Value> = async {
        let _permit = host.history_reads.try_acquire()?;
        let method = request["type"].as_str().context("Missing request type")?;
        let parent = request["parentAgentId"].as_str().context("Missing parent")?;
        let binding = resolve(&host, parent).await?;
        check(&host, &actor, lease.as_ref(), method, &binding)?;
        let target = parent.to_owned();
        let query = request.clone();
        let frame = host.db.call(move |db| {
            if query["type"] == LIST {
                let children = db.provider_children(&target)?;
                Ok(session_frame("agent.provider_subagents.list.response", json!({
                    "requestId":query["requestId"],"parentAgentId":target,"subagents":children,"error":null
                })))
            } else {
                let child = query["subagentId"].as_str().context("Missing child")?;
                let page = db.provider_child_page(&target, child, &query)?;
                Ok(session_frame("agent.provider_subagents.timeline.get.response", page))
            }
        }).await?;
        ensure!(resolve(&host, parent).await? == binding, "Parent changed");
        check(&host, &actor, lease.as_ref(), method, &binding)?;
        Ok(frame)
    }.await;
    result.unwrap_or_else(|_| refused(&request, "Child conversation unavailable"))
}

impl subscriptions::Subscriptions {
    pub(super) async fn provider_child(
        &self,
        host: &Host,
        actor: &Principal,
        lease: Option<&password::Lease>,
        ws: &mut WebSocket,
        event: &Value,
        capabilities: &Value,
    ) -> Result<()> {
        let change = &event["providerChild"];
        let history = change["kind"] == "timeline";
        if capabilities["provider_subagents"] != true
            || (history && capabilities["projected_subagent_timeline"] != true)
            || self.listeners(UPDATE).next().is_none()
        {
            return Ok(());
        }
        let Some(parent) = event["owner"].as_str() else {
            return Ok(());
        };
        let Ok(binding) = resolve(host, parent).await else {
            return Ok(());
        };
        for subscription in self.event_targets(UPDATE) {
            if check(
                host,
                actor,
                lease,
                if history { HISTORY } else { LIST },
                &binding,
            )
            .is_err()
            {
                return Ok(());
            }
            subscriptions::deliver(ws, session_frame(UPDATE, change.clone()), subscription).await?;
        }
        Ok(())
    }
}
