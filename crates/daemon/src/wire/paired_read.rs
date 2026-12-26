//! One-shot reads on an authenticated paired-device link.
use super::{directory, session_frame, timeline};
use crate::{Host, access};
use anyhow::{Result, anyhow, ensure};
use pilsner_host_links::Operation;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) async fn read(
    h: &Arc<Host>,
    principal: &access::Principal,
    request: &Value,
) -> Result<Value> {
    ensure!(
        principal.origin == access::Origin::Device
            && principal
                .session
                .as_deref()
                .is_some_and(|id| !id.is_empty()),
        "paired directory read unavailable"
    );
    read_directory(h, principal, request).await
}

pub(super) async fn read_directory(
    h: &Arc<Host>,
    principal: &access::Principal,
    request: &Value,
) -> Result<Value> {
    Operation::directory_read(request.clone())?;
    let kind = request["type"]
        .as_str()
        .ok_or_else(|| anyhow!("invalid paired directory read"))?;
    let mut query = request.clone();
    if matches!(kind, "fetch_agents_request" | "fetch_workspaces_request")
        && query.get("page").is_none()
    {
        query["page"] = json!({"limit":20});
    }
    if kind == "fetch_agent_timeline_request" {
        if query.get("limit").is_none() {
            query["limit"] = json!(20);
        }
        if let Some(cursor) = query.get("cursor") {
            ensure!(
                valid_timeline_cursor(&query["agentId"], cursor),
                "invalid paired timeline cursor"
            );
        }
    }
    let (canonical, args) = match kind {
        "fetch_agents_request" => ("agent.list", list_scope(&query)),
        "fetch_workspaces_request" => ("workspace.list", list_scope(&query)),
        "fetch_agent_request" => (
            "agent.get",
            json!({"id":query["agentId"],"agentId":query["agentId"]}),
        ),
        "fetch_workspace_request" => (
            "workspace.get",
            json!({"id":query["workspaceId"],"workspaceId":query["workspaceId"]}),
        ),
        "fetch_agent_timeline_request" => (
            "agent.logs",
            json!({
                "id":query["agentId"], "agentId":query["agentId"],
                "after":query["cursor"]["seq"].as_u64().unwrap_or_default(), "limit":query["limit"],
                "direction":query["direction"], "cursor":query["cursor"]
            }),
        ),
        _ => anyhow::bail!("unsupported paired directory read"),
    };
    let check = || -> Result<()> {
        principal.check(h.policy.as_ref(), canonical, &args)?;
        principal.check(h.policy.as_ref(), kind, &query)?;
        Ok(())
    };
    check()?;
    let (reply, payload) = match kind {
        "fetch_agent_request" => {
            let id = query["agentId"]
                .as_str()
                .ok_or_else(|| anyhow!("invalid agent ID"))?;
            let snapshot = timeline::snapshot_for(h, id.to_owned()).await;
            (
                "fetch_agent_response",
                snapshot.map(|agent| json!({"agentId":id,"agent":agent,"error":null})),
            )
        }
        "fetch_agents_request" => ("fetch_agents_response", directory::fetch(h, &query).await),
        "fetch_workspaces_request" => (
            "fetch_workspaces_response",
            directory::fetch(h, &query).await,
        ),
        "fetch_workspace_request" => (
            "fetch_workspace_response",
            directory::fetch(h, &query).await,
        ),
        "fetch_agent_timeline_request" => {
            let result = timeline::history(h, &query, Default::default(), false).await;
            if result["error"].is_null() {
                ("fetch_agent_timeline_response", Ok(result))
            } else {
                (
                    "fetch_agent_timeline_response",
                    Err(anyhow!("paired timeline unavailable")),
                )
            }
        }
        _ => anyhow::bail!("unsupported paired directory read"),
    };
    check()?;
    let Ok(mut payload) = payload else {
        return Ok(session_frame(
            "rpc_error",
            json!({
                "requestId":request["requestId"],"requestType":kind,
                "code":"host_operation_failed","error":"Paired directory read unavailable"
            }),
        ));
    };
    match kind {
        "fetch_agent_request" | "fetch_agent_timeline_request" => {
            protect_agent(h, principal, &mut payload["agent"])?;
            let workspace = payload["agent"]["workspaceId"]
                .as_str()
                .ok_or_else(|| anyhow!("paired workspace unavailable"))?
                .to_owned();
            let active =
                h.db.call(move |db| Ok(!db.workspace(&workspace)?.archived))
                    .await?;
            ensure!(active, "paired archived workspace unavailable");
            if kind == "fetch_agent_timeline_request" {
                protect_timeline(&query, &mut payload);
            }
        }
        "fetch_agents_request" => {
            if let Some(entries) = payload["entries"].as_array_mut() {
                for entry in entries {
                    protect_agent(h, principal, &mut entry["agent"])?;
                }
            }
        }
        "fetch_workspace_request" => protect_workspace(h, principal, &mut payload["workspace"])?,
        "fetch_workspaces_request" => {
            if let Some(entries) = payload["entries"].as_array_mut() {
                for entry in entries {
                    protect_workspace(h, principal, entry)?;
                }
            }
            if let Some(projects) = payload["emptyProjects"].as_array_mut() {
                for project in projects {
                    let scope = json!({"id":project["projectId"],"projectId":project["projectId"],"cwd":project["projectRootPath"]});
                    principal.check(h.policy.as_ref(), "project.list", &scope)?;
                    strip_metadata(project);
                }
            }
        }
        _ => {}
    }
    check()?;
    payload["requestId"] = request["requestId"].clone();
    Ok(session_frame(reply, payload))
}

fn list_scope(query: &Value) -> Value {
    let mut scope = json!({"archived":false,"filter":query["filter"],"page":query["page"]});
    for field in ["workspaceId", "projectId", "cwd"] {
        if let Some(value) = query["filter"].get(field) {
            scope[field] = value.clone();
        }
    }
    scope
}

fn protect_agent(h: &Host, principal: &access::Principal, agent: &mut Value) -> Result<()> {
    let id = agent["id"]
        .as_str()
        .ok_or_else(|| anyhow!("paired agent unavailable"))?;
    let workspace = agent["workspaceId"]
        .as_str()
        .ok_or_else(|| anyhow!("paired workspace unavailable"))?;
    let scope = json!({"id":id,"agentId":id,"workspaceId":workspace,"cwd":agent["cwd"]});
    principal.check(h.policy.as_ref(), "agent.get", &scope)?;
    principal.check(h.policy.as_ref(), "fetch_agent_request", &scope)?;
    principal.check(
        h.policy.as_ref(),
        "workspace.get",
        &json!({
            "id":workspace,"workspaceId":workspace,"cwd":agent["cwd"],
        }),
    )?;
    ensure!(
        agent["archivedAt"].is_null(),
        "paired archived agent unavailable"
    );
    strip_metadata(agent);
    if let Some(data) = agent.as_object_mut() {
        for field in [
            "options",
            "runtimeInfo",
            "lastError",
            "controls",
            "features",
        ] {
            data.remove(field);
        }
    }
    agent["labels"] = json!({});
    agent["pendingPermissions"] = json!([]);
    agent["persistence"] = Value::Null;
    Ok(())
}

fn protect_workspace(h: &Host, principal: &access::Principal, workspace: &mut Value) -> Result<()> {
    if workspace.is_null() {
        return Ok(());
    }
    let id = workspace["id"]
        .as_str()
        .or_else(|| workspace["workspaceId"].as_str())
        .ok_or_else(|| anyhow!("paired workspace unavailable"))?;
    let scope = json!({"id":id,"workspaceId":id,"projectId":workspace["projectId"],"cwd":workspace["workspaceDirectory"]});
    principal.check(h.policy.as_ref(), "workspace.get", &scope)?;
    principal.check(h.policy.as_ref(), "fetch_workspace_request", &scope)?;
    ensure!(
        workspace["archivedAt"].is_null(),
        "paired archived workspace unavailable"
    );
    strip_metadata(workspace);
    if let Some(object) = workspace.as_object_mut() {
        object.remove("labels");
    }
    Ok(())
}

fn strip_metadata(value: &mut Value) {
    if let Some(object) = value.as_object_mut() {
        object.remove("metadata");
    }
}

fn valid_timeline_cursor(agent: &Value, cursor: &Value) -> bool {
    let (Some(agent), Some(epoch)) = (agent.as_str(), cursor["epoch"].as_str()) else {
        return false;
    };
    let prefix = format!("ep-{agent}-");
    let positive = |version: &str| {
        version
            .as_bytes()
            .first()
            .is_some_and(|byte| (b'1'..=b'9').contains(byte))
            && version.bytes().all(|byte| byte.is_ascii_digit())
            && version.parse::<i64>().is_ok()
    };
    epoch
        .strip_prefix(&prefix)
        .is_some_and(|version| match version.split_once(".r") {
            Some((base, count)) => positive(base) && positive(count),
            None => positive(version),
        })
}

fn protect_timeline(request: &Value, payload: &mut Value) {
    if let Some(entries) = payload["entries"].as_array_mut() {
        entries.retain_mut(public_timeline_entry);
    }

    // Keep the storage page's boundaries even if every entry was private.
    // When storage returned no rows, a current in-window cursor is still a
    // useful boundary. A reset never reuses an old epoch or sequence.
    if payload["reset"] == false
        && payload["startCursor"].is_null()
        && payload["endCursor"].is_null()
        && let Some(cursor) = request.get("cursor")
        && cursor["epoch"] == payload["epoch"]
        && let (Some(seq), Some(first), Some(last)) = (
            cursor["seq"].as_u64(),
            payload["window"]["minSeq"].as_u64(),
            payload["window"]["maxSeq"].as_u64(),
        )
        && first > 0
        && (first..=last).contains(&seq)
    {
        payload["startCursor"] = cursor.clone();
        payload["endCursor"] = cursor.clone();
    }
}

fn public_timeline_entry(entry: &mut Value) -> bool {
    let item = &mut entry["item"];
    match item["type"].as_str() {
        Some("user_message" | "assistant_message" | "reasoning") => {
            if let Some(item) = item.as_object_mut() {
                item.remove("images");
                item.remove("sender");
            }
        }
        Some("error") => item["message"] = json!("Agent operation failed"),
        _ => return false,
    }
    if let Some(entry) = entry.as_object_mut() {
        entry.remove("additionalLogItems");
        // Only the two public text projection markers cross a paired link.
        // The route then adapts the result to its inner socket's capabilities.
        if let Some(markers) = entry.get_mut("collapsed").and_then(Value::as_array_mut) {
            markers
                .retain(|tag| matches!(tag.as_str(), Some("assistant_merge" | "reasoning_merge")));
        }
    }
    true
}
