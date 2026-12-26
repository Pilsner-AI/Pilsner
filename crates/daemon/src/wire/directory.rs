pub(super) use super::checkout_status::checkout;
use super::*;
use crate::dispatch::string;
use pilsner_storage::{HistoryRow, WorkspaceRow};
use std::collections::VecDeque;

/// All directory views of the same host share one transition time. A rename,
/// pin, or later event in the same status must not move the row to the top.
#[derive(Default)]
pub(super) struct StatusHistory {
    rows: HashMap<String, (String, Option<String>)>,
    order: VecDeque<String>,
}

impl StatusHistory {
    fn observe(&mut self, row: &WorkspaceRow) -> Option<String> {
        let id = &row.workspace.id;
        let now = || chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        if let Some((status, entered)) = self.rows.get_mut(id) {
            if *status != row.status {
                status.clone_from(&row.status);
                *entered = Some(now());
            }
            return entered.clone();
        }
        if self.rows.len() >= 65_536
            && let Some(oldest) = self.order.pop_front()
        {
            self.rows.remove(&oldest);
        }
        let entered = row
            .status_source_at
            .clone()
            .or_else(|| (row.status != "done").then(now));
        self.order.push_back(id.clone());
        self.rows
            .insert(id.clone(), (row.status.clone(), entered.clone()));
        entered
    }
}

/// Project only the outgoing descriptor. Shared directory fingerprints and
/// sequence numbers must always refer to the canonical status.
pub(super) fn legacy_status(frame: &mut Value) {
    fn adapt(workspace: &mut Value) {
        if workspace["status"] == "waiting" {
            workspace["status"] = json!("running");
        }
    }

    if frame["type"] != "session" {
        return;
    }
    let message = &mut frame["message"];
    match message["type"].as_str() {
        Some("fetch_workspaces_response") => {
            if let Some(rows) = message["payload"]["entries"].as_array_mut() {
                rows.iter_mut().for_each(adapt);
            }
        }
        Some("fetch_workspace_response") => adapt(&mut message["payload"]["workspace"]),
        Some("workspace_update") if message["payload"]["kind"] == "upsert" => {
            adapt(&mut message["payload"]["workspace"]);
        }
        _ => {}
    }
}

pub(super) fn workspace_item(h: &Host, row: WorkspaceRow) -> Value {
    let mut item = managed::descriptor(&row.workspace, &row.project, row.fields.as_ref());
    h.directories
        .checkout_observations
        .decorate(&row.workspace, &mut item);
    item["activityAt"] = json!(row.activity_at);
    item["lastUserMessageAt"] = json!(row.last_user_message_at);
    item["statusEnteredAt"] = json!(
        h.directories
            .workspace_status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .observe(&row)
    );
    item["status"] = json!(row.status);
    item["heartbeatCount"] = json!(row.heartbeat_count);
    item["waitingOn"] = json!(row.waiting_on);
    item
}

pub(super) async fn agent_item(h: &Host, row: HistoryRow) -> Value {
    let mut agent = snapshot(&row.agent, &row.workspace);
    h.decorate(&mut agent).await;
    let git = row.project.kind == "git";
    let managed = git && managed::is_managed(&h.home, &row.workspace);
    json!({"agent":agent,"project":{
        "projectKey":super::project_identity::key(&row.project),"projectName":row.project.name,"workspaceName":row.workspace.name,
        "checkout":{"cwd":row.workspace.cwd,"isGit":git,"currentBranch":row.branch.filter(|_|git),
        "remoteUrl":null,"isPaseoOwnedWorktree":managed,"mainRepoRoot":managed.then_some(&row.project.root)}
    }})
}

pub(crate) async fn attention(h: &Host) -> Vec<String> {
    h.workers
        .lock()
        .await
        .iter()
        .filter(|(_, worker)| worker.pending.count() > 0)
        .map(|(id, _)| id.clone())
        .collect()
}

fn page(next: Option<String>) -> Value {
    json!({"hasMore":next.is_some(),"nextCursor":next,"prevCursor":null})
}

pub(super) async fn refresh_workspace_heartbeats(h: &Host) {
    // Keep directory reads available when the automation inventory is unavailable.
    // The shared observer retries and publishes the next successful observation.
    let _ = h.background.refresh(h).await;
}

pub(super) async fn fetch(h: &Host, m: &Value) -> Result<Value> {
    fetch_for(h, m, true, true).await
}

pub(super) async fn fetch_for(
    h: &Host,
    m: &Value,
    supports_background_agents: bool,
    all_providers: bool,
) -> Result<Value> {
    ensure!(
        serde_json::to_vec(m)?.len() <= 128 * 1024,
        "directory request exceeds size limit"
    );
    if let Some(sub) = m.get("subscribe") {
        ensure!(sub.is_object(), "invalid directory subscription");
    }
    let request = m.clone();
    match m["type"].as_str() {
        Some("fetch_workspace_request") => {
            let id = string(m, "workspaceId")?;
            refresh_workspace_heartbeats(h).await;
            let heartbeats = h.background.heartbeat_counts();
            let waiting = attention(h).await;
            let terminals = h.workspace_live_priorities().await;
            let row =
                h.db.call(move |db| {
                    db.workspace_directory_member_with_heartbeats(
                        &id,
                        &json!({"includeBackground":true}),
                        &waiting,
                        &terminals,
                        &heartbeats,
                    )
                })
                .await?;
            Ok(json!({"workspace":row.map(|row| workspace_item(h, row)),"error":null}))
        }
        Some("fetch_workspaces_request") => {
            refresh_workspace_heartbeats(h).await;
            let heartbeats = h.background.heartbeat_counts();
            let waiting = attention(h).await;
            let terminals = h.workspace_live_priorities().await;
            let result =
                h.db.call(move |db| {
                    db.workspace_directory_with_heartbeats(
                        &request,
                        &waiting,
                        &terminals,
                        &heartbeats,
                    )
                })
                .await?;
            let items = result
                .entries
                .into_iter()
                .map(|row| workspace_item(h, row))
                .collect::<Vec<_>>();
            let empty = result
                .empty_projects
                .iter()
                .map(project)
                .collect::<Vec<_>>();
            Ok(json!({"entries":items,"emptyProjects":empty,"pageInfo":page(result.next)}))
        }
        Some("fetch_agents_request") => {
            let waiting = attention(h).await;
            let mut request = request;
            if let Some(keys) = request["filter"]["projectKeys"].as_array_mut()
                && keys
                    .iter()
                    .any(|v| v.as_str().is_some_and(|k| k.starts_with("remote:")))
            {
                // Keep existing local IDs accepted; repository identity may select several clones.
                let projects = h.db.call(|db| db.projects()).await?;
                let selected: std::collections::HashSet<_> =
                    keys.iter().filter_map(Value::as_str).collect();
                let ids = projects
                    .into_iter()
                    .filter_map(|p| {
                        selected
                            .contains(super::project_identity::key(&p).as_str())
                            .then_some(json!(p.id))
                    })
                    .collect::<Vec<_>>();
                keys.extend(ids);
            }
            let result =
                h.db.call(move |db| {
                    db.agent_directory_view(
                        &request,
                        &waiting,
                        supports_background_agents,
                        all_providers,
                    )
                })
                .await?;
            let mut entries = Vec::with_capacity(result.entries.len());
            for row in result.entries {
                entries.push(agent_item(h, row).await);
            }
            Ok(json!({"entries":entries,"pageInfo":page(result.next)}))
        }
        _ => anyhow::bail!("unknown directory"),
    }
}

pub(super) async fn create(
    h: &Arc<Host>,
    principal: &access::Principal,
    req: &Value,
    workspace: Option<&str>,
    key: &str,
) -> Result<Value> {
    validate_creation_policy(h, principal, req)?;
    let args = creation_args(req, workspace)?;
    let result = h
        .dispatch(principal, "agent.create", args, key.to_owned())
        .await?;
    timeline::snapshot_for(h, string(&result, "id")?).await
}

pub(super) fn validate_creation_visibility(request: &Value, workspace: bool) -> Result<()> {
    ensure!(
        request.get("background").is_none_or(Value::is_boolean),
        "background must be a boolean"
    );
    ensure!(
        request.get("callerAgentId").is_none()
            && (!workspace || request["agent"].get("callerAgentId").is_none()),
        "callerAgentId requires an authenticated agent binding"
    );
    ensure!(
        !workspace || request["agent"].get("background").is_none(),
        "Configure background on the workspace, not its initial agent"
    );
    Ok(())
}

pub(super) fn validate_creation_policy(
    h: &Host,
    principal: &access::Principal,
    req: &Value,
) -> Result<()> {
    if let Some(policy) = req["config"].get("toolPolicy") {
        crate::permissions::creation_policy(h, principal, policy)?;
    }
    Ok(())
}

pub(super) fn creation_args(req: &Value, workspace: Option<&str>) -> Result<Value> {
    validate_creation_visibility(req, false)?;
    let c = &req["config"];
    ensure!(
        !req["internal"].as_bool().unwrap_or_default(),
        "private helpers cannot be created remotely"
    );
    ensure!(
        ["parentId", "parentAgentId", "parent_id"]
            .iter()
            .all(|key| req[*key].is_null() && c[*key].is_null()),
        "agent parentage is assigned by the host"
    );
    let mut args = json!({"provider":c["provider"],"model":c["model"],"modeId":c["modeId"],"thinkingOptionId":c["thinkingOptionId"],"title":c["title"],"cwd":c["cwd"],
        "featureValues":c["featureValues"],"providerOptions":c["providerOptions"],"mcpServers":c["mcpServers"],
        "metadata":req["metadata"],"labels":req["labels"],
        "attachments":req["attachments"],"images":req["images"],
        "workspaceId":workspace,"prompt":req["initialPrompt"],"clientMessageId":req["clientMessageId"],"background":req["background"]});
    if req["type"] != "create_agent_request"
        && let Some(id) = req.get("agentId")
    {
        args["requestedAgentId"] = id.clone();
    }
    if let Some(text) = c.get("systemPrompt").filter(|text| !text.is_null()) {
        args["systemPrompt"] = text.clone();
    }
    if let Some(policy) = c.get("toolPolicy") {
        args["toolPolicy"] = policy.clone();
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_creation_forwards_explicit_tool_policy() -> Result<()> {
        let policy = json!({
            "preapproved":[{"kind":"mcp","server":"fixtures","tool":"Read"}],
            "unmatched":"deny",
            "denyMessage":"Use a different tool."
        });
        let mut req = json!({"config":{"provider":"codex","toolPolicy":policy}});
        let args = creation_args(&req, Some("workspace"))?;
        assert_eq!(args["toolPolicy"], policy);
        assert_eq!(args["workspaceId"], "workspace");
        req["config"]["toolPolicy"] = Value::Null;
        assert_eq!(
            creation_args(&req, None)?.get("toolPolicy"),
            Some(&Value::Null)
        );
        req["config"].as_object_mut().unwrap().remove("toolPolicy");
        assert!(creation_args(&req, None)?.get("toolPolicy").is_none());
        Ok(())
    }
}
