use super::*;
use crate::dispatch::string;
use std::path::Path;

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
    let args = json!({"provider":c["provider"],"model":c["model"],"modeId":c["modeId"],"thinkingOptionId":c["thinkingOptionId"],"title":c["title"],"cwd":c["cwd"],
        "workspaceId":workspace,"prompt":req["initialPrompt"],"clientMessageId":req["clientMessageId"],"background":req["background"]});
    let result = h
        .dispatch(principal, "agent.create", args, key.to_owned())
        .await?;
    timeline::snapshot_for(h, string(&result, "id")?).await
}
