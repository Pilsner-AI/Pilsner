//! Owner Hub status and disconnect, bound to an observation on the same socket.
use super::{Host, session_frame};
use crate::access::{Origin, Principal};
#[cfg(unix)]
use pilsner_hub_connector::{Record, RegistrationGuard, Snapshot, snapshot, status};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::task::JoinSet;

pub(super) const REQUEST: &str = "hub.management.daemon.get_status.request";
pub(super) const DISCONNECT: &str = "hub.management.daemon.disconnect.request";
const RESPONSE: &str = "hub.management.daemon.get_status.response";
const DISCONNECTED: &str = "hub.management.daemon.disconnect.response";
const UNAVAILABLE: &str = "Could not verify the saved Hub registration.";
const LOCAL_ONLY: &str =
    "Local registration removed without contacting Hub. Revoke the worker on Hub separately.";
const OBSERVATION_TTL: Duration = Duration::from_secs(30);
const MAX_USED_IDS: usize = 128;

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

fn may_disconnect(host: &Host, actor: &Principal, local_owner: bool, input: &Value) -> bool {
    authorized(host, actor, local_owner)
        && matches!(actor.origin, Origin::Local | Origin::ManagedLocal)
        && actor.check(host.policy.as_ref(), DISCONNECT, input).is_ok()
}

pub(super) fn advertise_disconnect(host: &Host, actor: &Principal, local_owner: bool) -> bool {
    may_disconnect(
        host,
        actor,
        local_owner,
        &json!({"type":DISCONNECT,"force":false}),
    )
}

fn error(kind: &str, id: &Value, code: &str, text: &str) -> Value {
    session_frame(
        "rpc_error",
        json!({"requestId":id,"requestType":kind,"code":code,"error":text}),
    )
}

fn forbidden(kind: &str, id: &Value) -> Value {
    error(
        kind,
        id,
        "forbidden",
        "Hub management is available only to the local owner.",
    )
}

#[cfg(unix)]
type Target = Option<Snapshot>;
#[cfg(not(unix))]
type Target = ();

struct Observation {
    request_id: String,
    target: Target,
    expires_at: Instant,
}

pub(super) struct Reply {
    request: Value,
    result: Value,
    observation: Option<Target>,
}

#[derive(Default)]
pub(super) struct Requests {
    pub(super) jobs: JoinSet<Reply>,
    observation: Option<Observation>,
    used_ids: HashSet<String>,
}

impl Requests {
    pub(super) fn start(
        &mut self,
        host: &Arc<Host>,
        actor: &Principal,
        local_owner: bool,
        request: &Value,
        bytes: usize,
    ) -> Option<Value> {
        let kind = request["type"].as_str().unwrap_or_default();
        let id = &request["requestId"];
        if !super::pairing::valid_id(id) || bytes > 4096 {
            return Some(error(
                kind,
                &Value::Null,
                "invalid_request",
                "Invalid Hub management request.",
            ));
        }
        let allowed = if kind == DISCONNECT {
            may_disconnect(host, actor, local_owner, request)
        } else {
            authorized(host, actor, local_owner)
        };
        if !allowed {
            return Some(forbidden(kind, id));
        }
        if !request.as_object().is_some_and(|fields| {
            fields.keys().all(|key| {
                matches!(key.as_str(), "type" | "requestId")
                    || (kind == DISCONNECT && key == "force")
            })
        }) || request
            .get("force")
            .is_some_and(|force| !force.is_boolean())
        {
            return Some(error(
                kind,
                id,
                "invalid_request",
                "Invalid Hub management request.",
            ));
        }
        if !self.jobs.is_empty() {
            return Some(error(kind, id, "busy", "Hub management is busy."));
        }
        let (host, actor, request) = (host.clone(), actor.clone(), request.clone());
        if kind == REQUEST {
            self.observation = None;
            self.jobs.spawn(async move {
                let (status, observation) = read_status(&host).await;
                Reply {
                    result: session_frame(
                        RESPONSE,
                        json!({"requestId":request["requestId"],"status":status}),
                    ),
                    request,
                    observation,
                }
            });
        } else {
            let request_id = id.as_str().expect("validated");
            if self.used_ids.len() >= MAX_USED_IDS
                || self.used_ids.contains(request_id)
                || !self.observation.as_ref().is_some_and(|saved| {
                    saved.request_id == request_id && Instant::now() < saved.expires_at
                })
            {
                return Some(error(
                    kind,
                    id,
                    "hub_status_required",
                    "Read fresh Hub status before disconnecting and reuse its request ID on this connection.",
                ));
            }
            let selected = self.observation.take().expect("validated");
            self.used_ids.insert(selected.request_id.clone());
            let id = id.clone();
            // Once admitted, finish checking and reconciling even if the socket closes after sending DELETE.
            let effect_request = request.clone();
            let task = tokio::spawn(async move {
                disconnect(host, actor, local_owner, &effect_request, selected).await
            });
            self.jobs.spawn(async move {
                let result = task.await.unwrap_or_else(|_| {
                    error(
                        DISCONNECT,
                        &id,
                        "hub_disconnect_unconfirmed",
                        "Could not confirm disconnect. Check Hub status before retrying.",
                    )
                });
                Reply {
                    request,
                    result,
                    observation: None,
                }
            });
        }
        None
    }

    pub(super) async fn deliver(
        &mut self,
        host: &Host,
        actor: &Principal,
        local_owner: bool,
        ws: &mut super::WebSocket,
        reply: Reply,
    ) -> anyhow::Result<()> {
        let kind = reply.request["type"].as_str().unwrap_or_default();
        let id = &reply.request["requestId"];
        if kind == DISCONNECT {
            let frame = if may_disconnect(host, actor, local_owner, &reply.request) {
                reply.result
            } else {
                forbidden(kind, id)
            };
            return super::send(ws, frame).await;
        }
        if !authorized(host, actor, local_owner) {
            return super::send(ws, forbidden(kind, id)).await;
        }
        super::send(ws, reply.result).await?;
        if let Some(target) = reply.observation {
            let request_id = id.as_str().expect("validated");
            if !self.used_ids.contains(request_id) && self.used_ids.len() < MAX_USED_IDS {
                self.observation = Some(Observation {
                    request_id: request_id.to_owned(),
                    target,
                    expires_at: Instant::now() + OBSERVATION_TTL,
                });
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
async fn read_status(host: &Host) -> (Value, Option<Target>) {
    let read = || {
        let home = host.home.clone();
        tokio::task::spawn_blocking(move || snapshot(&home))
    };
    let Ok(Ok(saved)) = read().await else {
        return (
            project("reconnecting", None, None, false, Some(UNAVAILABLE)),
            None,
        );
    };
    let Some(saved) = saved else {
        return (not_connected(), Some(None));
    };
    let (state, id, origin, grant, message) = match &saved.record {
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
            let verified = status::verify(worker).await.is_ok();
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
        return (
            project("reconnecting", None, None, false, Some(UNAVAILABLE)),
            None,
        );
    }
    let projected = project(state, id, origin, grant, message);
    (projected, Some(Some(saved)))
}

#[cfg(not(unix))]
async fn read_status(_: &Host) -> (Value, Option<Target>) {
    (
        project("not_connected", None, None, false, Some(UNAVAILABLE)),
        None,
    )
}

#[cfg(unix)]
async fn disconnect(
    host: Arc<Host>,
    actor: Principal,
    local_owner: bool,
    request: &Value,
    selected: Observation,
) -> Value {
    let id = &request["requestId"];
    let fail = |code, text| error(DISCONNECT, id, code, text);
    let home = host.home.clone();
    let Ok(Ok((guard, current))) = tokio::task::spawn_blocking(move || {
        let guard = RegistrationGuard::acquire(&home)?;
        let current = guard.snapshot()?;
        anyhow::Ok((guard, current))
    })
    .await
    else {
        return fail(
            "hub_registration_unavailable",
            "Could not lock or read the local Hub registration. Read fresh Hub status before retrying.",
        );
    };
    if Instant::now() >= selected.expires_at || current != selected.target {
        return fail(
            "hub_status_required",
            "Hub status changed or expired. Read fresh Hub status before disconnecting.",
        );
    }
    if !may_disconnect(&host, &actor, local_owner, request) {
        return forbidden(DISCONNECT, id);
    }
    let Some(saved) = current else {
        return session_frame(
            DISCONNECTED,
            json!({"requestId":id,"status":not_connected()}),
        );
    };
    let force = request["force"] == true;
    if !force {
        let Record::Registered(worker) = &saved.record else {
            return fail(
                "hub_enrollment_unconfirmed",
                "Hub enrollment needs reconciliation. Check Hub for an abandoned registration before clearing local state.",
            );
        };
        if status::revoke(worker).await.is_err() {
            return fail(
                "hub_revocation_unconfirmed",
                "Hub did not confirm revocation. Local registration retained; check Hub before retrying.",
            );
        }
    }
    // The same storage lock spans the remote effect and local commit.
    let input = request.clone();
    let removed = tokio::task::spawn_blocking(move || {
        if !may_disconnect(&host, &actor, local_owner, &input) {
            return None;
        }
        Some(guard.remove_snapshot(&saved).is_ok())
    })
    .await;
    match removed {
        Ok(Some(true)) => {
            let mut payload = json!({"requestId":id,"status":not_connected()});
            if force {
                payload["warning"] = json!(LOCAL_ONLY);
            }
            session_frame(DISCONNECTED, payload)
        }
        Ok(None) => forbidden(DISCONNECT, id),
        _ => fail(
            "hub_disconnect_unconfirmed",
            "Could not confirm local removal. Check Hub status before retrying.",
        ),
    }
}

#[cfg(not(unix))]
async fn disconnect(_: Arc<Host>, _: Principal, _: bool, request: &Value, _: Observation) -> Value {
    forbidden(DISCONNECT, &request["requestId"])
}

fn not_connected() -> Value {
    project("not_connected", None, None, false, None)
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
