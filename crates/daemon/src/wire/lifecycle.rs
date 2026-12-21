//! Graphical lifecycle of a locally owned daemon. The terminal worker is separate.
#[cfg(unix)]
mod drain;
#[cfg(unix)]
mod scope;
use super::{Host, Message, WebSocket, session_frame};
use crate::access::{Origin, Principal};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{future::Future, time::Duration};

pub(super) const SHUTDOWN: &str = "shutdown_server_request";
pub(super) const RESTART: &str = "restart_server_request";
const MAX_BYTES: usize = 4096;
const MAX_REASON_BYTES: usize = 512;
const ACK_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Intent {
    PreserveTerminals,
    CloseTerminals,
    Restart,
    RestartAndCloseTerminals,
}

fn request_id(input: &Value) -> Option<&Value> {
    let id = &input["requestId"];
    id.as_str()
        .filter(|id| !id.trim().is_empty() && id.len() <= 512 && !id.chars().any(char::is_control))
        .map(|_| id)
}

fn parse(input: &Value, bytes: usize) -> Option<Intent> {
    let kind = input["type"].as_str()?;
    if bytes > MAX_BYTES || request_id(input).is_none() {
        return None;
    }
    let extensions: &[&str] = match kind {
        SHUTDOWN => &["keepTerminals"],
        RESTART => &["reason", "killTerminals"],
        _ => return None,
    };
    if !input.as_object()?.keys().all(|key| {
        matches!(key.as_str(), "type" | "requestId") || extensions.contains(&key.as_str())
    }) {
        return None;
    }
    match kind {
        SHUTDOWN => match input.get("keepTerminals") {
            Some(Value::Bool(true)) => Some(Intent::PreserveTerminals),
            None | Some(Value::Bool(false)) => Some(Intent::CloseTerminals),
            _ => None,
        },
        RESTART
            if input.get("reason").is_none_or(|value| {
                value.as_str().is_some_and(|reason| {
                    reason.len() <= MAX_REASON_BYTES && !reason.chars().any(char::is_control)
                })
            }) =>
        {
            match input.get("killTerminals") {
                None | Some(Value::Bool(false)) => Some(Intent::Restart),
                Some(Value::Bool(true)) => Some(Intent::RestartAndCloseTerminals),
                _ => None,
            }
        }
        _ => None,
    }
}

fn owner(h: &Host, actor: &Principal, local_owner: bool) -> bool {
    local_owner
        && !h.remote_listener
        && h.listen.ip().is_loopback()
        && !*h.stop.borrow()
        && actor.origin == Origin::Local
        && actor.session.is_none()
        && h.policy
            .bind(Origin::Local)
            .is_ok_and(|origin| origin == Origin::Local)
        && actor
            .check(h.policy.as_ref(), "connect", &Value::Null)
            .is_ok()
        && actor
            .check(h.policy.as_ref(), "daemon.stop", &Value::Null)
            .is_ok()
}

pub(super) fn authorized(h: &Host, actor: &Principal, local_owner: bool) -> bool {
    owner(h, actor, local_owner)
        && actor
            .check(h.policy.as_ref(), SHUTDOWN, &json!({"keepTerminals":true}))
            .is_ok()
}

pub(super) fn restart_authorized(h: &Host, actor: &Principal, local_owner: bool) -> bool {
    owner(h, actor, local_owner)
        && actor
            .check(h.policy.as_ref(), "daemon.restart", &Value::Null)
            .is_ok()
        && actor
            .check(h.policy.as_ref(), RESTART, &json!({"killTerminals":false}))
            .is_ok()
}

pub(super) fn supports_teardown(h: &Host, actor: &Principal, local_owner: bool) -> bool {
    #[cfg(unix)]
    return h.supervisor.is_some()
        && drain::authorized(h, actor, local_owner, true)
        && drain::authorized(h, actor, local_owner, false);
    #[cfg(not(unix))]
    {
        let _ = (h, actor, local_owner);
        false
    }
}

fn error(kind: &str, id: &Value, code: &str, message: &str) -> Value {
    session_frame(
        "rpc_error",
        json!({
            "requestId":id, "requestType":kind, "code":code, "error":message,
        }),
    )
}

async fn flush(ws: &mut WebSocket, frame: Value) -> Result<()> {
    // Axum WebSocket::send delegates to SinkExt::send, which flushes the frame.
    ws.send(Message::Text(serde_json::to_string(&frame)?.into()))
        .await?;
    Ok(())
}

async fn flush_then_stop(
    deliver: impl Future<Output = Result<()>>,
    may_stop: impl FnOnce() -> bool,
    stop: impl FnOnce(),
) -> Result<bool> {
    tokio::time::timeout(ACK_TIMEOUT, deliver).await??;
    ensure!(
        may_stop(),
        "shutdown authority changed during acknowledgement"
    );
    stop();
    Ok(true)
}

fn restart_ack(client_id: &str, id: &Value, input: &Value) -> Value {
    let mut payload = json!({"status":"restart_requested", "clientId":client_id, "requestId":id});
    if let Some(reason) = input["reason"]
        .as_str()
        .filter(|reason| !reason.trim().is_empty())
    {
        payload["reason"] = json!(reason);
    }
    session_frame("status", payload)
}

async fn flush_then_restart(
    deliver: impl Future<Output = Result<()>>,
    may_restart: impl FnOnce() -> bool,
    restart: impl FnOnce() -> bool,
) -> Result<bool> {
    tokio::time::timeout(ACK_TIMEOUT, deliver).await??;
    Ok(may_restart() && restart())
}

async fn reject_restart(ws: &mut WebSocket, id: &Value, code: &str, text: &str) -> Result<bool> {
    tokio::time::timeout(ACK_TIMEOUT, flush(ws, error(RESTART, id, code, text))).await??;
    Ok(false)
}

#[cfg(unix)]
async fn teardown(
    h: &Host,
    actor: &Principal,
    local_owner: bool,
    client_id: &str,
    ws: &mut WebSocket,
    input: &Value,
) -> Result<bool> {
    let restart = input["type"] == RESTART;
    let kind = if restart { RESTART } else { SHUTDOWN };
    let id = &input["requestId"];
    let allowed = || drain::authorized(h, actor, local_owner, restart);
    let reply = |code, reason| error(kind, id, code, reason);
    let denied = || reply("access_denied", "Local daemon owner access is required.");
    let refusal = if !allowed() {
        denied()
    } else if let Some(reservation) = h.prepare_restart().await {
        match drain::close(h, actor, allowed).await {
            Ok(_guard) if allowed() => {
                let ack = if restart {
                    restart_ack(client_id, id, input)
                } else {
                    session_frame(
                        "status",
                        json!({
                            "status":"shutdown_requested", "clientId":client_id, "requestId":id,
                        }),
                    )
                };
                // Hold launch exclusion through the final lifecycle transition.
                return if restart {
                    flush_then_restart(flush(ws, ack), allowed, || h.request_restart(reservation))
                        .await
                } else {
                    flush_then_stop(flush(ws, ack), allowed, || h.request_stop()).await
                };
            }
            Ok(_) => denied(),
            Err(drain::Failure::Unavailable) => reply(
                "terminal_cleanup_unavailable",
                "Terminal ownership or permissions could not be verified. Check the running terminals.",
            ),
            Err(drain::Failure::Unconfirmed) => reply(
                "terminal_cleanup_unconfirmed",
                "Terminal closure could not be confirmed. Inspect the running terminals before retrying.",
            ),
        }
    } else {
        reply(
            "unsupported",
            "The local supervisor cannot prepare this operation.",
        )
    };
    tokio::time::timeout(ACK_TIMEOUT, flush(ws, refusal)).await??;
    Ok(false)
}

async fn restart(
    h: &Host,
    actor: &Principal,
    local_owner: bool,
    client_id: &str,
    ws: &mut WebSocket,
    input: &Value,
    bytes: usize,
) -> Result<bool> {
    let id = request_id(input).unwrap_or(&Value::Null);
    let allowed = || restart_authorized(h, actor, local_owner);
    let deny = "Local daemon owner access is required.";
    if !allowed() {
        return reject_restart(ws, id, "access_denied", deny).await;
    }
    match parse(input, bytes) {
        Some(Intent::Restart) => (),
        Some(Intent::RestartAndCloseTerminals) => {
            return reject_restart(
                ws,
                id,
                "unsupported",
                "This daemon can restart only with terminals preserved.",
            )
            .await;
        }
        _ => {
            return reject_restart(
                ws,
                id,
                "invalid_request",
                "Invalid daemon lifecycle request.",
            )
            .await;
        }
    }
    let Some(reservation) = h.prepare_restart().await else {
        return reject_restart(
            ws,
            id,
            "unsupported",
            "Restart is unavailable from this daemon; use its local supervisor or CLI.",
        )
        .await;
    };
    if !allowed() {
        return reject_restart(ws, id, "access_denied", deny).await;
    }
    // The reservation stays live through acknowledgement and is dropped
    // without a restart if the socket or policy check fails.
    flush_then_restart(
        flush(ws, restart_ack(client_id, id, input)),
        allowed,
        || h.request_restart(reservation),
    )
    .await
}

pub(super) async fn request(
    h: &Host,
    actor: &Principal,
    local_owner: bool,
    client_id: &str,
    ws: &mut WebSocket,
    input: &Value,
    bytes: usize,
) -> Result<bool> {
    #[cfg(unix)]
    if matches!(
        parse(input, bytes),
        Some(Intent::CloseTerminals | Intent::RestartAndCloseTerminals)
    ) {
        return teardown(h, actor, local_owner, client_id, ws, input).await;
    }
    if input["type"] == RESTART {
        return restart(h, actor, local_owner, client_id, ws, input, bytes).await;
    }
    let kind = SHUTDOWN;
    let intent = parse(input, bytes);
    let id = request_id(input).unwrap_or(&Value::Null);
    let allowed = || authorized(h, actor, local_owner);
    let rejected = if !allowed() {
        Some(error(
            kind,
            id,
            "access_denied",
            "Local daemon owner access is required.",
        ))
    } else {
        match intent {
            Some(Intent::PreserveTerminals) => None,
            Some(Intent::CloseTerminals) => Some(error(
                kind,
                id,
                "unsupported",
                "This daemon can shut down only with terminals preserved.",
            )),
            _ => Some(error(
                kind,
                id,
                "invalid_request",
                "Invalid daemon lifecycle request.",
            )),
        }
    };
    if let Some(reply) = rejected {
        tokio::time::timeout(ACK_TIMEOUT, flush(ws, reply)).await??;
        return Ok(false);
    }

    // Authorization has just been checked on this socket; check again at the
    // effect because socket backpressure can delay the acknowledgement.
    let ack = session_frame(
        "status",
        json!({
            "status":"shutdown_requested", "clientId":client_id, "requestId":id,
        }),
    );
    flush_then_stop(flush(ws, ack), allowed, || h.request_stop()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn teardown_and_preservation_are_distinct_intents() {
        let mut request = json!({"type":SHUTDOWN,"requestId":"r"});
        assert_eq!(parse(&request, 100), Some(Intent::CloseTerminals));
        request["keepTerminals"] = json!(false);
        assert_eq!(parse(&request, 100), Some(Intent::CloseTerminals));
        request["keepTerminals"] = json!(true);
        assert_eq!(parse(&request, 100), Some(Intent::PreserveTerminals));
        assert_eq!(parse(&request, MAX_BYTES + 1), None);
        request["keepTerminals"] = json!("true");
        assert_eq!(parse(&request, 100), None);
        request["keepTerminals"] = json!(true);
        request["owner"] = json!(true);
        assert_eq!(parse(&request, 100), None);
        let restart =
            json!({"type":RESTART,"requestId":"r","reason":"operator","killTerminals":true});
        assert_eq!(parse(&restart, 100), Some(Intent::RestartAndCloseTerminals));
        assert_eq!(
            parse(
                &json!({"type":SHUTDOWN,"requestId":"\n","keepTerminals":true}),
                100
            ),
            None
        );
    }

    #[test]
    fn accepts_only_bounded_restart_payload_and_correlates_ack() {
        let mut request = json!({"type":RESTART,"requestId":"r"});
        assert_eq!(parse(&request, 50), Some(Intent::Restart));
        request["killTerminals"] = json!(false);
        request["reason"] = json!("operator");
        assert_eq!(parse(&request, 100), Some(Intent::Restart));
        assert_eq!(
            restart_ack("owner", &request["requestId"], &request)["message"],
            json!({
                "type":"status","payload":{"status":"restart_requested","clientId":"owner","requestId":"r","reason":"operator"},
            })
        );
        request["reason"] = json!(" ".repeat(2));
        assert!(
            restart_ack("owner", &request["requestId"], &request)["message"]["payload"]
                .get("reason")
                .is_none()
        );
        request["reason"] = json!("x".repeat(MAX_REASON_BYTES + 1));
        assert_eq!(parse(&request, 1000), None);
        request["reason"] = json!("invalid\nnewline");
        assert_eq!(parse(&request, 100), None);
        request["reason"] = json!("operator");
        request["pid"] = json!(1);
        assert_eq!(parse(&request, 100), None);
    }

    #[tokio::test]
    async fn restart_needs_flush_live_authority_and_a_successful_commit() {
        let flushed = Cell::new(false);
        let invoked = Cell::new(false);
        let delivered = || async {
            flushed.set(true);
            Ok(())
        };
        let commit = || {
            assert!(flushed.get());
            invoked.set(true);
            true
        };
        assert!(
            !flush_then_restart(delivered(), || false, commit)
                .await
                .unwrap()
        );
        assert!(!invoked.get());
        assert!(
            flush_then_restart(async { anyhow::bail!("fixture closed") }, || true, commit)
                .await
                .is_err()
        );
        assert!(!invoked.get());
        assert!(
            !flush_then_restart(delivered(), || true, || false)
                .await
                .unwrap()
        );
        assert!(
            flush_then_restart(delivered(), || true, commit)
                .await
                .unwrap()
        );
        assert!(invoked.get());
    }

    #[tokio::test]
    async fn stop_requires_successful_flush_and_current_authority() {
        let flushed = Cell::new(false);
        let stopped = Cell::new(false);
        let stop = || {
            assert!(flushed.get());
            stopped.set(true);
        };
        let broken_socket = async { anyhow::bail!("fixture closed") };
        assert!(flush_then_stop(broken_socket, || true, stop).await.is_err());
        assert!(!stopped.get());
        let flush = || async {
            flushed.set(true);
            Ok(())
        };
        assert!(flush_then_stop(flush(), || false, stop).await.is_err());
        assert!(!stopped.get());
        assert!(flush_then_stop(flush(), || true, stop).await.unwrap());
        assert!(stopped.get());
    }
}
