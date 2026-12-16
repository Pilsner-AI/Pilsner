//! The host's configured GitHub account is independent of any open checkout.
use super::{Host, Origin, session_frame};
use crate::access::Principal;
use pilsner_forge::RepositorySearchError;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::Semaphore;

pub(super) const REQUEST: &str = "workspace.github.search_repositories.request";
const RESPONSE: &str = "workspace.github.search_repositories.response";
static SEARCHES: Semaphore = Semaphore::const_new(4);

pub(super) fn allowed(host: &Host, origin: Origin, session: Option<&str>) -> bool {
    // A repository-scoped organizational grant cannot expose a host-wide account.
    !matches!(origin, Origin::Organization | Origin::Device)
        && [REQUEST, "forge.inspect", "project.list.request"]
            .iter()
            .all(|method| {
                host.policy
                    .authorize(origin, session, method, &Value::Null)
                    .is_ok()
            })
}

fn error(id: &Value, code: &str, text: &str) -> Value {
    session_frame(
        "rpc_error",
        json!({
            "requestId":id, "requestType":REQUEST, "code":code, "error":text
        }),
    )
}

pub(super) fn reject(request: &Value, bytes: usize, active: usize) -> Option<Value> {
    let id = &request["requestId"];
    if !id.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 256) {
        Some(error(
            &Value::Null,
            "invalid_request",
            "Invalid repository search ID",
        ))
    } else if bytes > 8192 {
        Some(error(
            id,
            "invalid_request",
            "Repository search is too large",
        ))
    } else if active >= 4 {
        Some(error(id, "busy", "Project requests are busy"))
    } else {
        None
    }
}

pub(super) async fn reply(host: Arc<Host>, principal: Principal, request: Value) -> Value {
    let id = &request["requestId"];
    let check = || allowed(&host, principal.origin, principal.session.as_deref());
    let denied = || error(id, "access_denied", "Repository search denied");
    let invalid = || {
        error(
            id,
            "invalid_request",
            "Use a short query and a limit from 1 to 50",
        )
    };
    if !check() {
        return denied();
    }
    let Some(query) = request["query"].as_str() else {
        return invalid();
    };
    let limit = match request.get("limit") {
        Some(number) => match number.as_u64() {
            Some(n @ 1..=50) => n as usize,
            _ => return invalid(),
        },
        None => 20,
    };
    let Ok(_permit) = SEARCHES.try_acquire() else {
        return error(id, "busy", "Repository search is busy");
    };
    let forge = host.config.read().await.forge.clone();
    let result = forge.github_repositories(&host.home, query, limit).await;
    if !check() || !host.config.read().await.forge.same_configuration(&forge) {
        return denied();
    }
    let payload = match result {
        Ok(rows) => {
            json!({"requestId":id,"repositories":rows,"status":"success","available":true,"error":null})
        }
        Err(RepositorySearchError::Invalid) => return invalid(),
        Err(e @ (RepositorySearchError::Disabled | RepositorySearchError::Missing)) => {
            json!({"requestId":id,"repositories":[],"status":"unavailable","reason":"gh_missing","available":false,"error":e.to_string()})
        }
        Err(RepositorySearchError::Unauthenticated) => {
            json!({"requestId":id,"repositories":[],"status":"unauthenticated","available":false,"error":"Sign in to GitHub CLI on the execution host."})
        }
        Err(RepositorySearchError::Failed) => {
            json!({"requestId":id,"repositories":[],"status":"error","available":true,"error":"Could not load GitHub repositories. Try again."})
        }
    };
    session_frame(RESPONSE, payload)
}
