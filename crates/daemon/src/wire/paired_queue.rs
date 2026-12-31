//! Dedicated paired-device prompt admission without active-turn control.
use crate::{Host, access};
use anyhow::{Result, anyhow, ensure};
use pilsner_host_links::{Operation, Scope};
use pilsner_storage::PromptParts;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) async fn queue(
    h: &Arc<Host>,
    principal: &access::Principal,
    scope: Scope,
    id: &str,
    prompt: &str,
    message_id: &str,
) -> Result<Value> {
    ensure!(
        scope == Scope::Interact && principal.origin == access::Origin::Device,
        "paired prompt unavailable"
    );
    let device = principal
        .session
        .clone()
        .ok_or_else(|| anyhow!("paired prompt unavailable"))?;
    Operation::queue_prompt(id.into(), prompt.into(), message_id.into())?;
    let key = format!("paired-queue-v1-{device}:{message_id}");
    let issuer = h
        .pairing_issuer
        .borrow()
        .clone()
        .ok_or_else(|| anyhow!("paired prompt unavailable"))?;
    // Use only the authenticated device identity and the exact target ID. The
    // current workspace, grant, authorization, and receipt are checked before
    // the durable queue is changed, including for duplicate requests.
    let target = id.to_owned();
    let text = prompt.to_owned();
    let actor = principal.clone();
    let policy = h.policy.clone();
    let grants = h.grants.clone();
    let inserted = h.db.call(move |db| {
        let allowed = || -> Result<()> {
            ensure!(issuer.allows_interaction(&device)?, "paired prompt unavailable");
            Ok(())
        };
        allowed()?;
        let agent = db.agent(&target)?;
        let workspace = db.workspace(&agent.workspace_id)?;
        ensure!(!agent.archived && !workspace.archived, "paired prompt unavailable");
        let resource = json!({"id":target,"agentId":target,"workspaceId":workspace.id,"cwd":workspace.cwd});
        actor.check(policy.as_ref(), "agent.get", &resource)?;
        actor.check(policy.as_ref(), "workspace.get", &json!({
            "id":workspace.id,"workspaceId":workspace.id,"projectId":workspace.project_id,"cwd":workspace.cwd
        }))?;
        let mut request = resource;
        request["prompt"] = json!(text);
        request["activeTurnBehavior"] = json!("queue");
        actor.check(policy.as_ref(), "send_agent_message_request", &request)?;
        actor.check(policy.as_ref(), "agent.send", &request)?;
        allowed()?;
        // The private receipt key includes a device ID. Public timelines and queue
        // views must use the message's own ID, not that key.
        let (message, new) = db.enqueue_with_intent(
            &target, &key, &text, None, &PromptParts::default(), Some("queue"),
        )?;
        if new {
            grants.assign(&target, &message, actor);
        }
        Ok(new.then_some(agent))
    }).await.map_err(|_| anyhow!("paired prompt unavailable"))?;

    if let Some(record) = inserted {
        h.queue_changed(id);
        // Admission is already durable; activation may report its own failure.
        // A retained receipt continues to confirm the original admission.
        let _ = h.kick(record).await;
    }
    Ok(json!({
        "accepted":true,"agentId":id,"messageId":message_id,"activeTurnBehavior":"queue",
    }))
}
