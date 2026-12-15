use super::{Bridge, Frame, diff, json_frame, root};
use serde_json::{Value, json};
use std::path::PathBuf;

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
