//! Git's stash selector is positional. Never execute an accepted pop twice.
use super::{Host, directory, session_frame};
use crate::{access::Principal, checkout_scope::Scope, password};
use anyhow::{Context, Result, ensure};
use pilsner_storage::{CheckoutClaim, CheckoutEdit};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) const LIST: &str = "stash_list_request";
pub(super) const SAVE: &str = "stash_save_request";
pub(super) const POP: &str = "stash_pop_request";

fn frame(request: &Value, payload: Value) -> Value {
    let response = match request["type"].as_str() {
        Some(LIST) => "stash_list_response",
        Some(POP) => "stash_pop_response",
        _ => "stash_save_response",
    };
    session_frame(response, payload)
}

fn outcome(request: &Value, code: Option<&str>, message: &str) -> Value {
    let mut payload = json!({"cwd":request["cwd"],"requestId":request["requestId"],
        "error":code.map(|code|json!({"code":code,"message":message}))});
    if request["type"] == LIST {
        payload["entries"] = json!([]);
    } else {
        payload["success"] = json!(code.is_none());
    }
    frame(request, payload)
}

pub(super) fn busy(request: &Value) -> Value {
    outcome(request, Some("UNKNOWN"), "The checkout is busy")
}

fn uncertain(request: &Value) -> Value {
    outcome(
        request,
        Some("UNKNOWN"),
        "Stash outcome unknown; inspect Git status and the stash list before retrying",
    )
}

pub(super) async fn reply(
    host: Arc<Host>,
    actor: Principal,
    lease: Option<password::Lease>,
    request: Value,
) -> Value {
    let worker_request = request.clone();
    // The host owns the edit and its receipt even after a caller disconnects.
    match tokio::spawn(run(host, actor, lease, worker_request)).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => outcome(&request, Some("NOT_ALLOWED"), "Stash operation unavailable"),
        Err(_) => uncertain(&request),
    }
}

async fn run(
    host: Arc<Host>,
    actor: Principal,
    lease: Option<password::Lease>,
    mut request: Value,
) -> Result<Value> {
    let Ok(edit) = host.files.try_edit() else {
        return Ok(busy(&request));
    };
    let cwd = request["cwd"]
        .as_str()
        .context("Missing checkout")?
        .to_owned();
    ensure!(!cwd.is_empty() && cwd.len() <= 4096, "Invalid checkout");
    let scope = Scope::resolve(&host, cwd.clone(), None).await?;
    ensure!(
        tokio::fs::canonicalize(&scope.root).await? == scope.root,
        "Checkout changed"
    );
    request["workspaceId"] = json!(scope.id);
    let method = request["type"].as_str().context("Missing method")?;
    let check = || {
        ensure!(!*host.stop.borrow(), "Host is stopping");
        if let Some(lease) = &lease {
            ensure!(matches!(lease.has_changed(), Ok(false)), "Access changed");
        }
        actor.check(host.policy.as_ref(), "connect", &Value::Null)?;
        actor.check(host.policy.as_ref(), method, &request)
    };
    check()?;
    if method == LIST {
        let data =
            pilsner_workspaces::stash::execute(&scope.root, &scope.blocked, &request).await?;
        let current = Scope::resolve(&host, cwd, Some(scope.id.clone())).await?;
        ensure!(current == scope, "Checkout changed");
        check()?;
        return Ok(frame(&request, data));
    }
    let key = request["requestId"]
        .as_str()
        .context("Missing request ID")?
        .to_owned();
    let intent = json!({"workspace":scope.id,"method":method,"cwd":cwd,
        "branch":request["branch"],"stashIndex":request["stashIndex"]});
    let claim_key = key.clone();
    let claim = host
        .db
        .call(move |db| db.reserve_checkout_edit(CheckoutEdit::Stash, &claim_key, &intent))
        .await?;
    match claim {
        CheckoutClaim::Completed(error) => {
            check()?;
            return Ok(outcome(
                &request,
                error.as_deref(),
                "The original stash operation failed",
            ));
        }
        CheckoutClaim::Uncertain => return Ok(uncertain(&request)),
        CheckoutClaim::Execute => {}
    }
    let current = Scope::resolve(&host, cwd, Some(scope.id.clone())).await?;
    let payload = if current == scope && check().is_ok() {
        let Ok(payload) =
            pilsner_workspaces::stash::execute(&scope.root, &scope.blocked, &request).await
        else {
            return Ok(uncertain(&request));
        };
        payload
    } else {
        let refused = outcome(&request, Some("NOT_ALLOWED"), "Checkout access changed");
        refused["message"]["payload"].clone()
    };
    let code = payload["error"]["code"].as_str().map(str::to_owned);
    if host
        .db
        .call(move |db| db.finish_checkout_edit(CheckoutEdit::Stash, &key, code.as_deref()))
        .await
        .is_err()
    {
        return Ok(uncertain(&request));
    }
    drop(edit);
    if (payload["success"] == true || payload["error"]["code"] == "MERGE_CONFLICT")
        && actor
            .check(host.policy.as_ref(), "checkout_status_request", &request)
            .is_ok()
        && let Ok(status) = directory::checkout(&host, &request).await
    {
        let _ = host.events.send(json!({"checkoutChanged":status}));
    }
    Ok(frame(&request, payload))
}
