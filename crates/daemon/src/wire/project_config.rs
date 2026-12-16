//! Project settings operate only on a canonical, registered project root.
use super::{Host, session_frame};
use crate::access::Principal;
use pilsner_workspaces::config_edit::{self, EditError, Revision};
use pilsner_workspaces::setup_status::has_uncommitted_setup_changes;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

const WRITE: &str = "write_project_config_request";

fn rpc(request: &Value, code: &str, error: &str) -> Value {
    session_frame(
        "rpc_error",
        json!({
            "requestId":request["requestId"].as_str().filter(|s| s.len() <= 512).unwrap_or_default(),
            "requestType":request["type"], "code":code, "error":error,
        }),
    )
}

fn response(request: &Value, root: &str, mut payload: Value) -> Value {
    payload["repoRoot"] = json!(root);
    payload["requestId"] = request["requestId"].clone();
    let kind = if request["type"] == WRITE {
        "write_project_config_response"
    } else {
        "read_project_config_response"
    };
    session_frame(kind, payload)
}

pub(super) fn reject(m: &Value, bytes: usize, active: usize) -> Option<Value> {
    let Some(root) = m["repoRoot"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 8192)
    else {
        return Some(rpc(m, "invalid_request", "Invalid project root"));
    };
    if !m["requestId"]
        .as_str()
        .is_some_and(|v| !v.is_empty() && v.len() <= 512)
    {
        return Some(rpc(m, "invalid_request", "Invalid request ID"));
    }
    if active >= 4 {
        return Some(rpc(m, "busy", "Project settings are busy"));
    }
    if bytes > 512 * 1024 {
        return Some(response(
            m,
            root,
            json!({"ok":false,"error":EditError::InvalidProjectConfig}),
        ));
    }
    None
}

pub(super) async fn reply(host: Arc<Host>, principal: Principal, mut request: Value) -> Value {
    let write = request["type"] == WRITE;
    let method = if write {
        WRITE
    } else {
        "read_project_config_request"
    };
    let expected = if write {
        let Some(value) = request.get("expectedRevision") else {
            return rpc(
                &request,
                "invalid_request",
                "A revision or null is required",
            );
        };
        let Ok(revision) = serde_json::from_value::<Option<Revision>>(value.clone()) else {
            return rpc(&request, "invalid_request", "Invalid project revision");
        };
        revision
    } else {
        None
    };
    let input = if write {
        request["config"].take()
    } else {
        Value::Null
    };
    let submitted = request["repoRoot"].as_str().unwrap_or_default();
    let denied = || rpc(&request, "access_denied", "Project settings access denied");
    let missing = || {
        response(
            &request,
            submitted,
            json!({"ok":false,"error":EditError::ProjectNotFound}),
        )
    };
    let unavailable = || rpc(&request, "busy", "Project settings are unavailable");
    if principal
        .check(host.policy.as_ref(), "project.list.request", &Value::Null)
        .is_err()
    {
        return denied();
    }
    let Ok(permit) = host.project_edits.clone().try_acquire_owned() else {
        return unavailable();
    };
    if !Path::new(submitted).is_absolute() {
        return missing();
    }
    let Ok(root) = tokio::fs::canonicalize(submitted).await else {
        return missing();
    };
    let Ok(home) = tokio::fs::canonicalize(&host.home).await else {
        return unavailable();
    };
    if root.starts_with(&home) || home.starts_with(&root) {
        return missing();
    }
    let Some(canonical) = root.to_str().map(str::to_owned) else {
        return missing();
    };
    // Keep an accepted edit serialized with archive and setup until publication,
    // even when the socket disappears during the blocking filesystem operation.
    let admission = if write {
        Some(host.script_ports.clone().lock_owned().await)
    } else {
        None
    };
    let query = canonical.clone();
    let project = match host.db.call(move |db| db.settings_project(&query)).await {
        Ok(Some(id)) => id,
        Ok(None) => return missing(),
        Err(_) => return unavailable(),
    };
    let scope = json!({"projectId":project,"cwd":canonical,"repoRoot":canonical});
    let check = {
        let principal = principal.clone();
        let policy = host.policy.clone();
        let scope = scope.clone();
        move || {
            principal
                .check(policy.as_ref(), "project.list.request", &Value::Null)
                .is_ok()
                && principal.check(policy.as_ref(), method, &scope).is_ok()
                && principal
                    .check(policy.as_ref(), "file.read", &scope)
                    .is_ok()
                && (!write
                    || principal
                        .check(policy.as_ref(), "file.write", &scope)
                        .is_ok())
        }
    };
    if !check() {
        return denied();
    }
    let events = host.events.clone();
    let may_publish = check.clone();
    let project_id = project.clone();
    let file_root = root.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _admission = admission;
        let result = if write {
            let result = config_edit::write_if(&file_root, input, expected, may_publish);
            if let Ok(Some(_)) = result {
                let _ = events.send(json!({"projectChanged":project_id}));
            }
            result
        } else {
            config_edit::read(&file_root).map(Some)
        };
        (permit, result)
    })
    .await;
    let Ok((_permit, result)) = result else {
        return unavailable();
    };
    let may_inspect_git = || {
        principal
            .check(host.policy.as_ref(), "git.status", &scope)
            .is_ok()
    };
    let mut setup_changed = None;
    let mut payload = match result {
        Ok(Some(saved)) => {
            if may_inspect_git() {
                setup_changed = has_uncommitted_setup_changes(&root, saved.config.as_ref()).await;
            }
            json!({"ok":true, "config":saved.config, "revision":saved.revision})
        }
        Ok(None) => return denied(),
        Err(error) => json!({"ok":false, "error":error}),
    };
    let query = canonical.clone();
    match host.db.call(move |db| db.settings_project(&query)).await {
        Ok(Some(current)) if current == project => (),
        Ok(_) => return missing(),
        Err(_) => return unavailable(),
    }
    if !check() {
        return denied();
    }
    if let Some(changed) = setup_changed
        && may_inspect_git()
    {
        payload["hasUncommittedWorktreeSetupChanges"] = json!(changed);
    }
    response(&request, &canonical, payload)
}
