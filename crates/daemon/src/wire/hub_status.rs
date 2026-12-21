//! Read-only graphical Hub registration status for the local owner.
use super::{Host, session_frame};
use crate::access::{Origin, Principal};
use serde_json::{Value, json};

pub(super) const REQUEST: &str = "hub.management.daemon.get_status.request";
const RESPONSE: &str = "hub.management.daemon.get_status.response";
const UNAVAILABLE: &str = "Could not verify the saved Hub registration.";

pub(super) fn authorized(host: &Host, actor: &Principal, local_owner: bool) -> bool {
    cfg!(unix)
        && local_owner
        && host.listen.ip().is_loopback()
        && actor.session.is_none()
        && matches!(
            actor.origin,
            Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
        )
        && !*host.stop.borrow()
        && ["connect", REQUEST].into_iter().all(|method| {
            actor
                .check(host.policy.as_ref(), method, &Value::Null)
                .is_ok()
        })
}

pub(super) fn error(id: &Value, code: &str, text: &str) -> Value {
    session_frame(
        "rpc_error",
        json!({"requestId":id,"requestType":REQUEST,"code":code,"error":text}),
    )
}

pub(super) async fn reply(
    host: &Host,
    actor: &Principal,
    local_owner: bool,
    request: &Value,
) -> Value {
    let id = &request["requestId"];
    if !authorized(host, actor, local_owner) {
        return error(
            id,
            "forbidden",
            "Hub status is available only to the local owner.",
        );
    }
    if !request.as_object().is_some_and(|fields| {
        fields
            .keys()
            .all(|key| matches!(key.as_str(), "type" | "requestId"))
    }) {
        return error(id, "invalid_request", "Invalid Hub status request.");
    }
    let status = read_status(host).await;
    if !authorized(host, actor, local_owner) {
        return error(
            id,
            "forbidden",
            "Hub status is available only to the local owner.",
        );
    }
    session_frame(RESPONSE, json!({"requestId":id,"status":status}))
}

#[cfg(unix)]
async fn read_status(host: &Host) -> Value {
    use pilsner_hub_connector::{Record, record, status::verify};

    let read = || {
        let home = host.home.clone();
        tokio::task::spawn_blocking(move || record(&home))
    };
    let Ok(Ok(saved)) = read().await else {
        return project("reconnecting", None, None, false, Some(UNAVAILABLE));
    };
    let Some(saved) = saved else {
        return project("not_connected", None, None, false, None);
    };
    let (state, id, origin, grant, message) = match &saved {
        Record::Pending(draft) => (
            "reconnecting",
            None,
            Some(draft.origin.as_str()),
            false,
            Some("Hub enrollment needs reconciliation."),
        ),
        Record::Registered(worker) if worker.pending_workspaces.is_some() => (
            "reconnecting",
            Some(worker.id),
            Some(worker.origin.as_str()),
            false,
            Some("Hub permissions need reconciliation."),
        ),
        Record::Registered(worker) => {
            let verified = verify(worker).await.is_ok();
            (
                if verified {
                    "connected"
                } else {
                    "reconnecting"
                },
                Some(worker.id),
                Some(worker.origin.as_str()),
                verified && !worker.workspaces.is_empty(),
                (!verified).then_some(UNAVAILABLE),
            )
        }
    };
    // A concurrent CLI edit must not publish the previous registration or its grant.
    if !matches!(read().await, Ok(Ok(Some(current))) if current == saved) {
        return project("reconnecting", None, None, false, Some(UNAVAILABLE));
    }
    project(state, id, origin, grant, message)
}

#[cfg(not(unix))]
async fn read_status(_: &Host) -> Value {
    project("not_connected", None, None, false, Some(UNAVAILABLE))
}

fn project(
    state: &str,
    id: Option<uuid::Uuid>,
    origin: Option<&str>,
    execute: bool,
    message: Option<&str>,
) -> Value {
    json!({
        "state":state, "daemonId":id, "hubOrigin":origin,
        "permissions": if execute { vec!["hub.execute"] } else { vec![] },
        "connectedAt":null, "lastError":message,
    })
}
