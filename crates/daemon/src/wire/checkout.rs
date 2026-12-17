//! Checkout reads run outside the socket loop and authorize the resolved workspace.
use super::{Host, session_frame};
use crate::{access::Principal, checkout_scope::Scope};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) const LIST: &str = "checkout.commits.list.request";
pub(super) const FILE: &str = "checkout.commits.file_diff.request";

fn response(request: &Value, mut data: Value, error: Value) -> Value {
    data["cwd"] = request["cwd"].clone();
    data["requestId"] = request["requestId"].clone();
    data["error"] = error;
    if request["type"] == FILE {
        data["sha"] = request["sha"].clone();
        data["path"] = request["path"].clone();
        session_frame("checkout.commits.file_diff.response", data)
    } else {
        session_frame("checkout.commits.list.response", data)
    }
}

pub(super) fn unavailable(request: &Value, message: &str) -> Value {
    let payload = if request["type"] == FILE {
        json!({"file":null})
    } else {
        json!({"baseRef":null,"commits":[]})
    };
    response(
        request,
        payload,
        json!({"code":"UNKNOWN","message":message}),
    )
}

pub(super) async fn history(host: Arc<Host>, actor: Principal, mut request: Value) -> Value {
    let Ok(_permit) = host.history_reads.try_acquire() else {
        return unavailable(&request, "Checkout history is busy");
    };
    let result: Result<Value> = async {
        let cwd = request["cwd"]
            .as_str()
            .context("Missing checkout")?
            .to_owned();
        ensure!(!cwd.is_empty() && cwd.len() <= 4096, "Invalid checkout");
        let scope = Scope::resolve(&host, cwd.clone(), None).await?;
        request["workspaceId"] = json!(scope.id);
        let method = request["type"].as_str().context("Missing method")?;
        let check = || {
            actor.check(host.policy.as_ref(), "connect", &Value::Null)?;
            actor.check(host.policy.as_ref(), method, &request)
        };
        check()?;
        let file = if method == FILE {
            Some((
                request["sha"].as_str().context("Missing commit")?,
                request["path"].as_str().context("Missing path")?,
            ))
        } else {
            None
        };
        let result = pilsner_workspace_bridge::history::read(
            &scope.root,
            &scope.blocked,
            scope.base.as_deref(),
            file,
        )
        .await?;
        // Recheck after Git returns: an archive or a new nested checkout can
        // invalidate even a read that began with a valid grant.
        let current = Scope::resolve(&host, cwd, Some(scope.id.clone())).await?;
        ensure!(current == scope, "Checkout changed");
        check()?;
        Ok(result)
    }
    .await;
    match result {
        Ok(data) => response(&request, data, Value::Null),
        Err(_) => unavailable(&request, "Checkout history is unavailable"),
    }
}
