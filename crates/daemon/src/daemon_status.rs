//! Pinned daemon status projection. Do not serialize host configuration or catalog details.
use super::{Host, access::Principal, dispatch::Discovery, wire::session_frame};
use pilsner_catalog::{Entry, Status};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) fn error(request: &Value, code: &str, detail: &str) -> Value {
    session_frame(
        "rpc_error",
        json!({
            "requestId":request["requestId"].as_str().filter(|id| id.len() <= 512).unwrap_or_default(),
            "requestType":"daemon.get_status.request",
            "code":code,"error":detail
        }),
    )
}

pub(super) fn readable(host: &Host, principal: &Principal, request: &Value) -> bool {
    principal
        .check(host.policy.as_ref(), "status", &json!({}))
        .is_ok()
        && (request["includeProviders"] == false
            || principal
                .check(
                    host.policy.as_ref(),
                    "get_providers_snapshot_request",
                    &json!({}),
                )
                .is_ok())
}

pub(super) async fn reply(
    host: &Arc<Host>,
    principal: &Principal,
    request: &Value,
    owner: bool,
    remote: bool,
) -> Value {
    let Some(id) = request["requestId"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 512)
    else {
        return error(
            request,
            "invalid_request",
            "Missing daemon status request ID",
        );
    };
    for flag in ["includeProviders", "forceRefresh"] {
        if request.get(flag).is_some_and(|value| !value.is_boolean()) {
            return error(
                request,
                "invalid_request",
                "Daemon status options must be boolean",
            );
        }
    }
    if !readable(host, principal, request) {
        return error(request, "access_denied", "Daemon status denied");
    }

    let mut providers = Vec::new();
    if request["includeProviders"] != false {
        let mut query = json!({"requestId":id});
        let mut discovery = Discovery::Cached;
        if request["forceRefresh"] == true {
            // Daemon read access alone cannot start configured provider commands.
            if principal
                .check(host.policy.as_ref(), "provider.refresh", &json!({}))
                .is_err()
            {
                return error(request, "access_denied", "Provider refresh denied");
            }
            let selected = host
                .config
                .read()
                .await
                .providers
                .iter()
                .filter(|(_, provider)| provider.probe && !provider.disabled)
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            if !selected.is_empty() {
                discovery = Discovery::Refresh;
                query["providers"] = json!(selected);
            }
        }
        let Ok(snapshot) = host.provider_snapshot(&query, discovery).await else {
            return error(
                request,
                "handler_error",
                "Could not read daemon provider availability",
            );
        };
        providers = snapshot
            .entries
            .into_iter()
            .map(provider_availability)
            .collect();
    }

    let (password_configured, managed_by_env) = {
        let config = host.config.read().await;
        (
            config.password_configured(),
            config.launch_password.is_some(),
        )
    };
    if !readable(host, principal, request) {
        return error(request, "access_denied", "Daemon status denied");
    }
    let mut status = session_frame(
        "daemon.get_status.response",
        json!({
            "requestId":id,"serverId":host.server_id,"version":env!("CARGO_PKG_VERSION"),
            "pid":std::process::id(),"listen":host.listen.to_string(),
            "startedAt":host.started_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            // Required by both pinned codecs; this native daemon has no Node executable.
            "nodePath":"",
            "passwordConfigured":password_configured,"passwordManagedByEnv":managed_by_env,
            "providers":providers,
        }),
    );
    if cfg!(unix) && (owner || remote) {
        let (tailscale, listeners) = host.tailscale.status(host, remote).await;
        status["message"]["payload"]["tailscale"] = tailscale;
        status["message"]["payload"]["extraListeners"] = listeners;
    }
    #[cfg(unix)]
    if host.supervisor.is_some() && principal.origin == crate::access::Origin::Local {
        let home = host.home.clone();
        let pending = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            let runtime = crate::config_home::Home::open(&home)?
                .and_then(|h| h.runtime().transpose())
                .transpose()?
                .ok_or_else(|| anyhow::anyhow!("missing runtime"))?;
            runtime.pending_drain()
        })
        .await;
        status["message"]["payload"]["terminalCleanupUnconfirmed"] = match pending {
            Ok(Ok(None)) => json!([]),
            Ok(Ok(Some(receipt))) => json!([{
                "pid":receipt.pid, "role":"terminal-worker",
                "reason":"unconfirmed", "detail":"Worker exit was not confirmed.",
            }]),
            _ => {
                return error(
                    request,
                    "terminal_cleanup_unconfirmed",
                    "Cannot verify terminal cleanup state.",
                );
            }
        };
    }
    status
}

fn provider_availability(entry: Entry) -> Value {
    let error = match entry.status {
        Status::Ready => None,
        Status::Loading => Some("Provider availability has not been checked."),
        Status::Error => Some("Provider availability check failed."),
        Status::Unavailable if !entry.enabled => Some("Provider is disabled."),
        Status::Unavailable => Some("Provider executable not found."),
    };
    json!({"provider":entry.provider,"available":error.is_none(),"error":error})
}
