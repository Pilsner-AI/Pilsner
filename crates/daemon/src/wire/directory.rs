use super::*;
use crate::dispatch::string;
use std::path::Path;

pub(super) async fn checkout(h: &Host, m: &Value) -> Result<Value> {
    let cwd = string(m, "cwd")?;
    let target = cwd.clone();
    let allowed =
        h.db.call(move |db| {
            Ok(db.workspaces(false)?.iter().any(|w| w.cwd == target)
                || db.projects()?.iter().any(|p| p.root == target))
        })
        .await?;
    ensure!(allowed, "directory not registered");
    let is_git = Path::new(&cwd).join(".git").exists();
    let mut status = json!({"cwd":cwd,"error":null,"isGit":is_git,"isPaseoOwnedWorktree":false,
        "repoRoot":null,"currentBranch":null,"isDirty":null,"baseRef":null,"aheadBehind":null,
        "aheadOfOrigin":null,"behindOfOrigin":null,"hasRemote":false,"remoteUrl":null});
    if is_git {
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
    let args = json!({"provider":c["provider"],"model":c["model"],"modeId":c["modeId"],"title":c["title"],"cwd":c["cwd"],
        "workspaceId":workspace,"prompt":req["initialPrompt"],"clientMessageId":req["clientMessageId"],"background":req["background"]});
    let result = h
        .dispatch(principal, "agent.create", args, key.to_owned())
        .await?;
    timeline::snapshot_for(h, string(&result, "id")?).await
}
