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

pub(super) async fn providers(h: &Host) -> Result<Vec<Value>> {
    let search = std::env::var_os("PATH").unwrap_or_default();
    let mut statuses = std::collections::BTreeMap::new();
    for provider in pilsner_providers::discover(&h.home, &search) {
        statuses.insert(
            provider.provider.id().to_owned(),
            (true, provider.resolved.is_some()),
        );
    }
    let config = h.config.read().await;
    for (name, setting) in &config.providers {
        let available = setting
            .command
            .as_ref()
            .map(|p| pilsner_providers::resolve_command(p, &h.home, &search).is_some())
            .unwrap_or_else(|| statuses.get(name).is_some_and(|(_, v)| *v));
        statuses.insert(name.clone(), (!setting.disabled, available));
    }
    Ok(statuses
        .into_iter()
        .map(|(provider, (enabled, ready))| {
            json!({
                "provider":provider,"enabled":enabled,"status":if ready{"ready"}else{"unavailable"},
                "models":[],"modes":[]
            })
        })
        .collect())
}
pub(super) async fn create(
    h: &Arc<Host>,
    req: &Value,
    workspace: Option<&str>,
    key: &str,
) -> Result<Value> {
    let c = &req["config"];
    ensure!(
        !req["internal"].as_bool().unwrap_or_default(),
        "private helpers cannot be created remotely"
    );
    let args = json!({"provider":c["provider"],"model":c["model"],"title":c["title"],"cwd":c["cwd"],
        "workspaceId":workspace,"prompt":req["initialPrompt"],"background":req["background"]});
    let result = h.dispatch("agent.create", args, key.to_owned()).await?;
    timeline::snapshot_for(h, string(&result, "id")?).await
}
