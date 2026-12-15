use super::{Bridge, Frame, diff, json_frame, root};
use pilsner_workspaces::branches as local;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(crate) async fn branches(
    bridge: &Bridge,
    roots: &[PathBuf],
    blocked: &[PathBuf],
    message: &Value,
    kind: &str,
) -> Frame {
    let cwd = message["cwd"].as_str().unwrap_or("");
    let request = message["requestId"].as_str().unwrap_or("");
    let (reply, mut payload) = match kind {
        "branch_suggestions_request" => (
            "branch_suggestions_response",
            json!({"branches":[],"branchDetails":[]}),
        ),
        "validate_branch_request" => (
            "validate_branch_response",
            json!({"exists":false,"isRemote":false,"resolvedRef":null}),
        ),
        "checkout_switch_branch_request" => (
            "checkout_switch_branch_response",
            json!({"cwd":cwd,"success":false,"branch":message["branch"].as_str().unwrap_or("")}),
        ),
        _ => (
            "checkout.worktrees.list.response",
            json!({"cwd":cwd,"worktrees":[]}),
        ),
    };
    let structured = matches!(
        kind,
        "checkout_switch_branch_request" | "checkout.worktrees.list.request"
    );
    let result = async {
        let _guard = if kind == "checkout_switch_branch_request" { Some(bridge.writes.lock().await) } else { None };
        let root = root(roots, blocked, cwd).await.map_err(|err| ("NOT_ALLOWED", err.to_string()))?;
        diff::require_checkout(&root).await.map_err(|err| ("NOT_GIT_REPO", err.to_string()))?;
        let err = |err: anyhow::Error| ("UNKNOWN", err.to_string());
        let invalid = || ("NOT_ALLOWED", "Invalid Git request arguments".to_owned());
        match kind {
            "branch_suggestions_request" => {
                let query = message.get("query").map(|v| v.as_str().ok_or_else(invalid)).transpose()?.unwrap_or("");
                let exact = message.get("refMode").map(|v| (v == "exact").then_some(true).ok_or_else(invalid)).transpose()?.unwrap_or(false);
                let limit = message.get("limit").map(|v| v.as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(invalid)).transpose()?.unwrap_or(50);
                let details = local::suggest(&root, query, limit, exact).await.map_err(err)?;
                payload["branches"] = json!(details.iter().map(|row| &row.name).collect::<Vec<_>>());
                payload["branchDetails"] = json!(details);
            }
            "validate_branch_request" => {
                let name = message["branchName"].as_str().ok_or_else(invalid)?;
                if let Some(branch) = local::resolve(&root, name).await.map_err(err)? {
                    payload["exists"] = json!(true);
                    payload["resolvedRef"] = json!(branch.name);
                    payload["isRemote"] = json!(branch.source == local::BranchSource::Remote);
                }
            }
            "checkout_switch_branch_request" => {
                if blocked.iter().any(|path| path.starts_with(&root)) {
                    return Err(("NOT_ALLOWED", "The checkout contains restricted workspace paths".to_owned()));
                }
                let name = message["branch"].as_str().ok_or_else(invalid)?;
                let source = local::switch(&root, blocked, name).await.map_err(err)?;
                payload["success"] = json!(true);
                payload["source"] = json!(source);
            }
            _ => {
                let rows = local::worktrees(&root).await.map_err(err)?;
                let mut entries = Vec::new();
                for entry in rows["worktrees"].as_array().into_iter().flatten() {
                    if entry["bare"] == true || entry.get("prunable").is_some() { continue; }
                    let Some(path) = entry["worktree"].as_str().map(Path::new) else { continue; };
                    let Some(path_str) = path.to_str() else { continue; };
                    // A linked worktree's location is only visible under its own grant.
                    if super::root(roots, blocked, path_str).await.is_err() { continue; }
                    let Ok(metadata) = tokio::fs::metadata(path).await else { continue; };
                    let time = metadata.created().or_else(|_| metadata.modified()).unwrap_or(std::time::UNIX_EPOCH);
                    let date: chrono::DateTime<chrono::Utc> = time.into();
                    entries.push(json!({"path":path,"branchName":entry["branch"].as_str().and_then(|branch| branch.strip_prefix("refs/heads/")),
                        "head":entry["HEAD"].as_str().filter(|sha| !sha.bytes().all(|b| b == b'0')), "createdAt":date.to_rfc3339(), "containsCwd":path == root}));
                    if entries.len() == 200 { break; }
                }
                payload["worktrees"] = json!(entries);
            }
        }
        Ok(())
    }.await;
    payload["requestId"] = json!(request);
    payload["error"] = match result {
        Ok(()) => Value::Null,
        Err((code, message)) if structured => json!({"code":code,"message":message}),
        Err((_, message)) => json!(message),
    };
    json_frame(reply, payload)
}

pub(crate) async fn commit(
    bridge: &Bridge,
    roots: &[PathBuf],
    blocked: &[PathBuf],
    message: &Value,
) -> Frame {
    let cwd = message["cwd"].as_str().unwrap_or("");
    let request = message["requestId"].as_str().unwrap_or("");
    let result = async {
        let subject = message
            .get("message")
            .map(Value::as_str)
            .map(|value| value.ok_or(("NOT_ALLOWED", "Invalid commit message".to_owned())))
            .transpose()?;
        let add_all = message
            .get("addAll")
            .map(Value::as_bool)
            .map(|value| value.ok_or(("NOT_ALLOWED", "Invalid addAll option".to_owned())))
            .transpose()?
            .unwrap_or(true);
        let _guard = bridge.writes.lock().await;
        let root = root(roots, blocked, cwd)
            .await
            .map_err(|err| ("NOT_ALLOWED", err.to_string()))?;
        if blocked.iter().any(|path| path.starts_with(&root)) {
            return Err((
                "NOT_ALLOWED",
                "The checkout contains restricted workspace paths".to_owned(),
            ));
        }
        diff::require_checkout(&root)
            .await
            .map_err(|err| ("NOT_GIT_REPO", err.to_string()))?;
        pilsner_workspaces::commit_checkout(&root, blocked, subject, add_all)
            .await
            .map_err(|err| ("UNKNOWN", err.to_string()))?;
        Ok(())
    }
    .await;
    let success = result.is_ok();
    let error = result
        .err()
        .map(|(code, message)| json!({"code":code,"message":message}));
    json_frame(
        "checkout_commit_response",
        json!({"cwd":cwd,"requestId":request,"success":success,"error":error}),
    )
}
