//! Handshake compatibility for the two pinned client generations.
use super::*;
use axum::extract::ws::CloseFrame;

pub(super) async fn close(ws: &mut WebSocket, code: u16, reason: &'static str) {
    let frame = CloseFrame {
        code,
        reason: reason.into(),
    };
    let _ =
        tokio::time::timeout(Duration::from_secs(2), ws.send(Message::Close(Some(frame)))).await;
}

pub(super) async fn receive(ws: &mut WebSocket) -> Result<Value> {
    let first = match tokio::time::timeout(Duration::from_secs(15), ws.recv()).await {
        Err(_) => {
            close(ws, 4001, "Hello timeout").await;
            anyhow::bail!("hello timeout")
        }
        Ok(frame) => frame.context("socket closed")??,
    };
    let value = match first {
        Message::Text(text) => serde_json::from_str::<Value>(&text).ok(),
        _ => None,
    };
    if value
        .as_ref()
        .is_some_and(|frame| frame["type"] == "tunnel_hello")
    {
        return Ok(value.unwrap());
    }
    let Some(hello) = value.filter(|h| {
        h["type"] == "hello"
            && h["clientId"]
                .as_str()
                .is_some_and(|v| !v.trim().is_empty() && v.len() <= 1024)
            && matches!(
                h["clientType"].as_str(),
                Some("mobile" | "browser" | "cli" | "mcp" | "hub")
            )
            && h["protocolVersion"].is_i64()
            && h.get("capabilities").is_none_or(Value::is_object)
    }) else {
        close(ws, 4002, "Invalid hello").await;
        anyhow::bail!("invalid hello")
    };
    if hello["protocolVersion"].as_i64().unwrap_or_default() < 1 {
        reject(ws, &hello, "incompatible_protocol", false).await;
        anyhow::bail!("incompatible protocol")
    }
    Ok(hello)
}

pub(super) async fn reject(ws: &mut WebSocket, hello: &Value, reason: &str, password: bool) {
    let (code, text) = match reason {
        "incompatible_protocol" => (4003, "Incompatible protocol version"),
        "password_required" => (4401, "Password required"),
        "incorrect_password" => (4401, "Incorrect password"),
        _ => (4401, "Connection refused"),
    };
    let caps = &hello["capabilities"];
    let evolvable = caps["evolvable_hello_rejection"] == true;
    if evolvable || caps["hello_rejection"] == true || !hello["auth"].is_null() {
        let wire_reason = if !evolvable && reason == "unsupported_session" {
            "incompatible_protocol"
        } else {
            reason
        };
        let accepts = if password && wire_reason != "incompatible_protocol" {
            vec!["password"]
        } else {
            Vec::new()
        };
        let _ = send(
            ws,
            json!({"type":"hello.rejected","reason":wire_reason,"accepts":accepts}),
        )
        .await;
    }
    close(ws, code, text).await;
}
