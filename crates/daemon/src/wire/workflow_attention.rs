//! Read-only owner inbox. Each item still uses the underlying review authority.
use super::{Host, Origin, Value, access, ensure, json};
use anyhow::Result;
use std::sync::Arc;

const REQUEST: &str = "workspace.workflow.attention.request";

pub(crate) fn available(host: &Host, actor: &access::Principal, owner: bool) -> bool {
    owner
        && !host.remote_listener
        && actor.session.is_none()
        && matches!(actor.origin, Origin::Local | Origin::ManagedLocal)
        && actor
            .check(host.policy.as_ref(), REQUEST, &Value::Null)
            .is_ok()
}

pub(crate) fn visible(
    host: &Host,
    actor: &access::Principal,
    row: &pilsner_storage::WorkflowAttention,
) -> bool {
    let (method, scope) = match row.kind.as_str() {
        "experimentReview" => (
            "workspace.experiment.inspect.request",
            json!({"workspaceId":row.workspace_id,"experimentId":row.subject_id,"runId":row.run_id}),
        ),
        "swarmApproval" | "swarmEvidence" => (
            "workspace.swarm.inspect.request",
            json!({"workspaceId":row.workspace_id,"swarmId":row.subject_id,"runId":row.run_id}),
        ),
        _ => return false,
    };
    actor
        .check(
            host.policy.as_ref(),
            "workspace.get",
            &json!({"id":row.workspace_id,"workspaceId":row.workspace_id}),
        )
        .is_ok()
        && actor.check(host.policy.as_ref(), method, &scope).is_ok()
}

pub(super) async fn list(
    host: &Arc<Host>,
    actor: &access::Principal,
    owner: bool,
) -> Result<Value> {
    ensure!(
        available(host, actor, owner),
        "Workflow reviews unavailable"
    );
    let can_read = |method| {
        actor
            .check(host.policy.as_ref(), method, &Value::Null)
            .is_ok()
    };
    let swarms = can_read("workspace.swarm.inspect.request");
    let research = can_read("workspace.experiment.inspect.request");
    let rows = host
        .db
        .call(move |db| {
            db.visible_workflow_attention(&chrono::Utc::now().to_rfc3339(), 101, swarms, research)
        })
        .await?;
    let mut items = Vec::new();
    for row in rows {
        if !visible(host, actor, &row) {
            continue;
        }
        items.push(
            json!({"workspaceId":row.workspace_id,"kind":row.kind,"subjectId":row.subject_id,
            "runId":row.run_id,"title":row.title,"count":row.count,"since":row.since}),
        );
    }
    ensure!(
        available(host, actor, owner),
        "Workflow reviews unavailable"
    );
    let has_more = items.len() > 100;
    items.truncate(100);
    Ok(json!({"serverId":host.server_id,"items":items,"hasMore":has_more}))
}
