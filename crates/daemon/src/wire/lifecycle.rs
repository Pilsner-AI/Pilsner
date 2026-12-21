//! Graphical shutdown of a locally owned daemon. The terminal worker is separate.
use super::{Host, Message, WebSocket, session_frame};
use crate::access::{Origin, Principal};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{future::Future, time::Duration};

pub(super) const SHUTDOWN: &str = "shutdown_server_request";
pub(super) const RESTART: &str = "restart_server_request";
const MAX_BYTES: usize = 4096;
const ACK_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Intent {
    PreserveTerminals,
    CloseTerminals,
    Restart,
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
            if input.get("reason").is_none_or(Value::is_string)
                && input.get("killTerminals").is_none_or(Value::is_boolean) =>
        {
            Some(Intent::Restart)
        }
        _ => None,
    }
}

pub(super) fn authorized(h: &Host, actor: &Principal, local_owner: bool) -> bool {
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
        && actor
            .check(h.policy.as_ref(), SHUTDOWN, &json!({"keepTerminals":true}))
            .is_ok()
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

pub(super) async fn request(
    h: &Host,
    actor: &Principal,
    local_owner: bool,
    client_id: &str,
    ws: &mut WebSocket,
    input: &Value,
    bytes: usize,
) -> Result<bool> {
    let kind = if input["type"] == RESTART {
        RESTART
    } else {
        SHUTDOWN
    };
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
            Some(Intent::Restart) => Some(error(
                kind,
                id,
                "unsupported",
                "Restart the daemon from its local supervisor or CLI.",
            )),
            None => Some(error(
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
    fn only_explicit_terminal_preservation_is_a_supported_intent() {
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
        assert_eq!(parse(&restart, 100), Some(Intent::Restart));
        assert_eq!(
            parse(
                &json!({"type":SHUTDOWN,"requestId":"\n","keepTerminals":true}),
                100
            ),
            None
        );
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
