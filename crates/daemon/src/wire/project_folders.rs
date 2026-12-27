use super::{Host, protocol_error, session_frame};
use crate::access::Principal;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::sync::Semaphore;

pub(super) const REQUEST: &str = "directory_suggestions_request";
static SCANS: Semaphore = Semaphore::const_new(4);

pub(super) fn global(m: &Value) -> bool {
    (m["cwd"].is_null() || m["cwd"] == "")
        && m["workspaceId"].is_null()
        && m["includeFiles"] != true
        && m["includeDirectories"] != false
        && (m["matchMode"].is_null() || m["matchMode"] == "fuzzy")
}

pub(super) fn reject(m: &Value, size: usize, active: usize) -> Option<Value> {
    let id = &m["requestId"];
    if !id.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 256) {
        Some(protocol_error(&Value::Null, "Invalid folder search ID"))
    } else if size > 8192 || !m["query"].as_str().is_some_and(|s| s.len() <= 1024) {
        Some(protocol_error(id, "Invalid folder search"))
    } else if active >= 4 {
        Some(protocol_error(id, "Folder search is busy"))
    } else {
        None
    }
}

pub(super) async fn reply(h: Arc<Host>, actor: Principal, m: Value) -> Value {
    let allowed = || {
        actor.check(h.policy.as_ref(), REQUEST, &m).is_ok()
            && actor
                .check(h.policy.as_ref(), "project.list.request", &Value::Null)
                .is_ok()
    };
    let denied = || protocol_error(&m["requestId"], "Project discovery unavailable");
    if !allowed() {
        return denied();
    }
    let query = m["query"].as_str().unwrap_or_default().trim().to_owned();
    let limit = m["limit"].as_u64().unwrap_or(25).clamp(1, 100) as usize;
    let mut dirs = Vec::new();
    if !query.is_empty() {
        let Ok(permit) = SCANS.try_acquire() else {
            return protocol_error(&m["requestId"], "Folder search is busy");
        };
        let private = h.home.clone();
        let search = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let root = std::env::home_dir()?.canonicalize().ok()?;
            let private = private.canonicalize().ok()?;
            Some(pilsner_workspaces::project_directory::suggest(
                &root, &private, &query, limit,
            ))
        });
        if let Ok(Ok(Some(paths))) = tokio::time::timeout(Duration::from_secs(1), search).await {
            for path in paths {
                let Some(path) = path.to_str() else { continue };
                dirs.push(path.to_owned());
            }
        }
        // Keep the existing registered-workspace search for projects outside HOME.
        if dirs.len() < limit
            && let Ok(Some(frame)) = h.index_wire(&m).await
            && let Some(paths) = frame["message"]["payload"]["directories"].as_array()
        {
            for path in paths.iter().filter_map(Value::as_str) {
                if !dirs.iter().any(|item| item == path) {
                    dirs.push(path.to_owned());
                    if dirs.len() == limit {
                        break;
                    }
                }
            }
        }
    }
    if !allowed() {
        return denied();
    }
    dirs.retain(|path| {
        let scope = json!({"cwd":path,"repoRoot":path});
        ["project.add.request", "project.create"]
            .iter()
            .all(|action| actor.check(h.policy.as_ref(), action, &scope).is_ok())
    });
    let entries: Vec<_> = dirs
        .iter()
        .map(|path| json!({"kind":"directory","path":path}))
        .collect();
    session_frame(
        "directory_suggestions_response",
        json!({
            "requestId":m["requestId"],"directories":dirs,"entries":entries,"error":null
        }),
    )
}
