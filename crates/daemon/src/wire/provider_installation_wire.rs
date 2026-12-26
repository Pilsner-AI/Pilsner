//! Provider install frames in the pinned client contract (FSL-1.1-ALv2).
use super::{
    Host, Origin, WebSocket, session_frame,
    subscriptions::{self, Subscriptions},
};
use crate::{access::Principal, provider_installation as installation};
use anyhow::Result;
use serde_json::{Value, json};
use std::sync::Arc;

const INSPECT: &str = "provider.installation.inspect.request";
const CHECK: &str = "provider.installation.check_updates.request";
const SUBSCRIBE: &str = "provider.installation.update.subscribe.request";
const UPDATE: &str = "provider.installation.update.request";

pub(super) fn handles(kind: &str) -> bool {
    matches!(kind, INSPECT | CHECK | SUBSCRIBE | UPDATE)
}

pub(super) struct Subscription {
    provider: String,
    sequence: u64,
}

pub(super) async fn reply(
    host: &Arc<Host>,
    principal: &Principal,
    local_owner: bool,
    subs: &mut Subscriptions,
    message: &Value,
    bytes: usize,
) -> Value {
    let kind = message["type"]
        .as_str()
        .expect("provider installation request");
    let slot = match kind {
        INSPECT => "installation",
        CHECK => "updateCheck",
        _ => "update",
    };
    let provider = message["provider"].as_str().filter(|id| {
        !id.is_empty()
            && id.len() <= 96
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    });
    let id = message["requestId"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 256);
    let response = |mut result: Value| {
        result["requestId"] = json!(id);
        session_frame(&kind.replace(".request", ".response"), result)
    };
    let error =
        |error: &str| response(json!({"provider":provider.unwrap_or(""),slot:null,"error":error}));
    let Some(provider) = provider else {
        return error("unknown provider ID");
    };
    if id.is_none()
        || bytes > 16 * 1024
        || message
            .get("refresh")
            .is_some_and(|item| !item.is_boolean())
    {
        return error("Invalid provider installation request");
    }
    let permission = if kind == UPDATE {
        "daemon.manage"
    } else {
        "daemon.read"
    };
    let scope = json!({"provider":provider});
    if principal.check(host.policy.as_ref(), kind, &scope).is_err()
        || principal
            .check(host.policy.as_ref(), permission, &scope)
            .is_err()
    {
        return error("Provider installation access denied");
    }
    let can_start = local_owner && principal.origin == Origin::Local;
    if kind == UPDATE && !can_start {
        return error("Provider updates require the local host owner");
    }
    let mut result = host.inspect_installation(kind, provider, message).await;
    if !result["error"].is_null() {
        return response(result);
    }
    if matches!(kind, INSPECT | CHECK) && message["refresh"] == true {
        host.provider_updates.clear_failed(host, provider);
    }
    match kind {
        INSPECT => {
            result["installation"]["canUpdate"] = json!(
                can_start
                    && result["installation"]["canUpdate"] == true
                    && principal
                        .check(host.policy.as_ref(), "daemon.manage", &scope)
                        .is_ok()
                    && principal
                        .check(host.policy.as_ref(), UPDATE, &scope)
                        .is_ok()
            );
        }
        SUBSCRIBE => {
            let (sequence, snapshot) = host.provider_updates.snapshot(provider);
            let key = if subs.owned {
                pilsner_domain::id("sub")
            } else {
                provider.to_owned()
            };
            if subs.full() && !subs.provider_updates.contains_key(&key) {
                return error("Subscription limit reached");
            }
            subs.provider_updates.insert(
                key.clone(),
                Subscription {
                    provider: provider.into(),
                    sequence,
                },
            );
            if subs.owned {
                result["subscriptionId"] = json!(key);
            }
            result["update"] = snapshot;
        }
        UPDATE => match installation::start(host, provider).await {
            Ok(snapshot) => result["update"] = snapshot,
            Err(failure) => return error(&failure.to_string()),
        },
        _ => {}
    }
    response(result)
}

pub(super) async fn deliver(
    host: &Host,
    principal: &Principal,
    subs: &mut Subscriptions,
    ws: &mut WebSocket,
    event: &Value,
) -> Result<()> {
    let Some(kind @ (installation::PROGRESS | installation::CLEARED)) = event["type"].as_str()
    else {
        return Ok(());
    };
    let payload = &event["payload"];
    let (Some(provider), Some(sequence)) =
        (payload["provider"].as_str(), event["sequence"].as_u64())
    else {
        return Ok(());
    };
    let scope = json!({"provider":provider});
    let allowed = || {
        principal.check(host.policy.as_ref(), kind, &scope).is_ok()
            && principal
                .check(host.policy.as_ref(), "daemon.read", &scope)
                .is_ok()
    };
    for (id, sub) in &mut subs.provider_updates {
        if sub.provider == provider && sequence > sub.sequence {
            sub.sequence = sequence;
            if allowed() {
                subscriptions::deliver(
                    ws,
                    session_frame(kind, payload.clone()),
                    if subs.owned { id } else { "" },
                )
                .await?;
            }
        }
    }
    Ok(())
}
