use super::*;
use crate::dispatch::string;
use pilsner_storage::{HistoryRow, WorkspaceRow};
use std::path::Path;

pub(super) fn workspace_item(row: WorkspaceRow) -> Value {
    let mut item = managed::descriptor(&row.workspace, &row.project, row.fields.as_ref());
    item["activityAt"] = json!(row.activity_at);
    item["status"] = json!(row.status);
    item
}

pub(super) async fn agent_item(h: &Host, row: HistoryRow) -> Value {
    let mut agent = snapshot(&row.agent, &row.workspace);
    h.decorate(&mut agent).await;
    let git = row.project.kind == "git";
    json!({"agent":agent,"project":{
        "projectKey":row.project.id,"projectName":row.project.name,"workspaceName":row.workspace.name,
        "checkout":{"cwd":row.workspace.cwd,"isGit":git,"currentBranch":row.branch.filter(|_|git),
        "remoteUrl":null,"isPaseoOwnedWorktree":managed::is_managed(&h.home,&row.workspace),"mainRepoRoot":null}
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

pub(super) async fn fetch(h: &Host, m: &Value) -> Result<Value> {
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
            let waiting = attention(h).await;
            let terminals = h.terminal_activity.priorities().await;
            let row =
                h.db.call(move |db| {
                    db.workspace_directory_member_with_activity(
                        &id,
                        &json!({"includeBackground":true}),
                        &waiting,
                        &terminals,
                    )
                })
                .await?;
            Ok(json!({"workspace":row.map(workspace_item),"error":null}))
        }
        Some("fetch_workspaces_request") => {
            let waiting = attention(h).await;
            let terminals = h.terminal_activity.priorities().await;
            let result =
                h.db.call(move |db| {
                    db.workspace_directory_with_activity(&request, &waiting, &terminals)
                })
                .await?;
            let items = result
                .entries
                .into_iter()
                .map(workspace_item)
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
            let result =
                h.db.call(move |db| db.agent_directory(&request, &waiting))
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

pub(super) async fn checkout(h: &Host, m: &Value) -> Result<Value> {
    let cwd = string(m, "cwd")?;
    let target = cwd.clone();
    let (allowed, managed) =
        h.db.call(move |db| {
            let workspaces = db.workspaces(false)?;
            let allowed = workspaces.iter().any(|w| w.cwd == target)
                || db.projects()?.iter().any(|p| p.root == target);
            let managed = if let Some(w) = workspaces
                .iter()
                .find(|w| w.cwd == target && w.kind == "worktree")
            {
                let fields = db.worktree_descriptors()?;
                fields
                    .get(&w.id)
                    .and_then(|f| f["baseBranch"].as_str())
                    .map(|base| {
                        Ok::<_, anyhow::Error>((db.project(&w.project_id)?.root, base.to_owned()))
                    })
                    .transpose()?
            } else {
                None
            };
            Ok((allowed, managed))
        })
        .await?;
    ensure!(allowed, "directory not registered");
    let is_git = Path::new(&cwd).join(".git").exists();
    let mut status = json!({"cwd":cwd,"error":null,"isGit":is_git,"isPaseoOwnedWorktree":false,
        "repoRoot":null,"currentBranch":null,"isDirty":null,"baseRef":null,"aheadBehind":null,
        "aheadOfOrigin":null,"behindOfOrigin":null,"hasRemote":false,"remoteUrl":null});
    status["requestId"] = m["requestId"].clone();
    if is_git {
        if let Some((main, base)) = managed {
            status["isPaseoOwnedWorktree"] = json!(true);
            status["baseRef"] = json!(base);
            status["mainRepoRoot"] = json!(main);
        }
        let info = pilsner_workspaces::execute(Path::new(&cwd), "git.status", json!({})).await?;
        status["repoRoot"] = json!(cwd);
        status["isDirty"] = json!(info["entries"].as_array().is_some_and(|e| !e.is_empty()));
        let branch = info["branch"]
            .as_str()
            .unwrap_or_default()
            .trim_start_matches("No commits yet on ")
            .split("...")
            .next();
        status["currentBranch"] = json!(branch.filter(|s| !s.starts_with("HEAD ")));
        status["hasRemote"] = json!(info["branch"].as_str().is_some_and(|b| b.contains("...")));
    }
    Ok(status)
}

pub(super) async fn create(
    h: &Arc<Host>,
    principal: &access::Principal,
    req: &Value,
    workspace: Option<&str>,
    key: &str,
) -> Result<Value> {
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
        "featureValues":c["featureValues"],"providerOptions":c["providerOptions"],
        "metadata":req["metadata"],"labels":req["labels"],
        "attachments":req["attachments"],"images":req["images"],
        "workspaceId":workspace,"prompt":req["initialPrompt"],"clientMessageId":req["clientMessageId"],"background":req["background"]});
    if let Some(text) = c.get("systemPrompt").filter(|text| !text.is_null()) {
        args["systemPrompt"] = text.clone();
    }
    let result = h
        .dispatch(principal, "agent.create", args, key.to_owned())
        .await?;
    timeline::snapshot_for(h, string(&result, "id")?).await
}
