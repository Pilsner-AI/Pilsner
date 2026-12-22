use crate::{Auth, Direct};
use futures_util::{SinkExt, StreamExt};
use pilsner_frame_transport::Framing;
use serde_json::{Value, json};
use std::{fmt, time::Duration};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::{
    Error, Message,
    client::IntoClientRequest,
    http::header::{AUTHORIZATION, HeaderValue},
    protocol::{CloseFrame, WebSocketConfig},
};
use uuid::Uuid;

const VERSION: u64 = 1;
const DEFLATE_RAW: &str = "deflate-raw";
pub(crate) const MAX_MESSAGE_SIZE: usize = 100 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum ConnectionError {
    InvalidEndpoint,
    UpgradeTimeout,
    UpgradeFailed {
        status: Option<u16>,
    },
    Authentication,
    Rejected {
        reason: String,
        accepts: Vec<String>,
        message: Option<String>,
    },
    UnsupportedVersion {
        server: u64,
    },
    HelloTimeout,
    InvalidHello,
    Disconnected {
        code: Option<u16>,
    },
    MessageTooLarge,
    Transport,
}

impl fmt::Display for ConnectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidEndpoint => f.write_str("Invalid WebSocket endpoint; supply a ws:// or wss:// host URL"),
            Self::UpgradeTimeout => f.write_str("The host did not respond to the WebSocket upgrade; check the address and network"),
            Self::UpgradeFailed { status: Some(status) } => write!(f,"Host rejected the WebSocket upgrade (HTTP {status}); check the WebSocket path and proxy"),
            Self::UpgradeFailed { status: None } => f.write_str("Could not connect to the WebSocket host; check the address, TLS, and network"),
            Self::Authentication => f.write_str("Host rejected authentication during the WebSocket upgrade; check the credential"),
            Self::Rejected { reason, accepts, message } => {
                let detail = match reason.as_str() {
                    "password_required" => "Host requires a password",
                    "incorrect_password" => "Host rejected the supplied credential",
                    "incompatible_protocol" => "Host does not accept WebSocket protocol version 1; check the client and server versions",
                    "invalid_hello" => "Host did not accept the client hello",
                    _ => "Host refused the connection",
                };
                write!(f,"{detail} ({reason})")?;
                if let Some(message) = message { write!(f,": {message}")?; }
                if !accepts.is_empty() { write!(f,"; accepts {}", accepts.join(", "))?; }
                Ok(())
            }
            Self::UnsupportedVersion { server } => write!(f,"Host reports unsupported WebSocket protocol version {server}; this SDK uses version 1"),
            Self::HelloTimeout => f.write_str("Host timed out during hello; check the endpoint and host logs"),
            Self::InvalidHello => f.write_str("Host did not return valid server_info; verify that this is a Pilsner or Paseo WebSocket endpoint"),
            Self::Disconnected { code: Some(code) } => write!(f,"Host disconnected before server_info (WebSocket close {code})"),
            Self::Disconnected { code: None } => f.write_str("Host disconnected before server_info"),
            Self::MessageTooLarge => f.write_str("Host message exceeded the 100 MiB WebSocket limit"),
            Self::Transport => f.write_str("WebSocket transport failed; check the connection and host logs"),
        }
    }
}
impl std::error::Error for ConnectionError {}

pub(crate) async fn connect(
    url: &str,
    auth: Auth,
) -> Result<(Direct, Value, Uuid), ConnectionError> {
    let parsed = url::Url::parse(url).map_err(|_| ConnectionError::InvalidEndpoint)?;
    if !matches!(parsed.scheme(), "ws" | "wss")
        || parsed.host().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(ConnectionError::InvalidEndpoint);
    }
    let mut request = url
        .into_client_request()
        .map_err(|_| ConnectionError::InvalidEndpoint)?;
    if let Auth::Password(pw) = &auth
        && !pw.is_empty()
        && pw.bytes().all(bearer_safe)
    {
        // An upgrade header also works against proxies and older Paseo hosts.
        // Avoid offering a subprotocol that Pilsner may decline on rejection.
        let mut value = HeaderValue::from_str(&format!("Bearer {pw}"))
            .map_err(|_| ConnectionError::Authentication)?;
        value.set_sensitive(true);
        request.headers_mut().insert(AUTHORIZATION, value);
    }
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_SIZE))
        .max_frame_size(Some(MAX_MESSAGE_SIZE));
    let (mut ws, _) = timeout(
        Duration::from_secs(8),
        tokio_tungstenite::connect_async_with_config(request, Some(config), false),
    )
    .await
    .map_err(|_| ConnectionError::UpgradeTimeout)?
    .map_err(|error| match error {
        Error::Http(response) if matches!(response.status().as_u16(), 401 | 403) => {
            ConnectionError::Authentication
        }
        Error::Http(response) => ConnectionError::UpgradeFailed {
            status: Some(response.status().as_u16()),
        },
        _ => ConnectionError::UpgradeFailed { status: None },
    })?;
    let client_id = Uuid::new_v4();
    let mut hello = json!({"type":"hello","clientId":client_id,"clientType":"cli","protocolVersion":VERSION,
        "appVersion":env!("CARGO_PKG_VERSION"),"clientInfo":{"name":"Pilsner CLI","platform":platform()},
        "capabilities":{"hello_rejection":true,"evolvable_hello_rejection":true,
            "binary_chunking_v1":true,"frame_codecs":[DEFLATE_RAW],
            "owned_subscriptions":true,"explicit_event_subscriptions":true,
            "reasoning_merge_enum":true,"all_providers":true,"custom_mode_icons":true,
            "timeline_notifications":true,"selective_agent_timeline":true,
            "background_agents":true,"workspace_waiting_status":true}});
    let (credentials, secret) = match &auth {
        Auth::None => (None, None),
        Auth::Local(token) => (
            Some(json!({"kind":"localCredential","token":token})),
            Some(token.as_str()),
        ),
        Auth::Password(password) if !password.is_empty() => (
            Some(json!({"kind":"password","password":password})),
            Some(password.as_str()),
        ),
        Auth::Password(_) => (None, None),
    };
    if let Some(credentials) = credentials {
        hello["auth"] = credentials;
    }
    let info = timeout(Duration::from_secs(10), async {
        ws.send(Message::Text(hello.to_string().into()))
            .await
            .map_err(transport_error)?;
        read(&mut ws, secret).await
    })
    .await
    .map_err(|_| ConnectionError::HelloTimeout)??;
    Ok((ws, info, client_id))
}

// Paseo 0.20.1 (ccec0727) and 0.21.3 (78ce8ef3) negotiate these independently.
// The plain server_info frame is the boundary; version strings are informational.
pub(crate) fn framing(info: &Value) -> Framing {
    let features = &info["features"];
    Framing {
        chunking: features["binaryChunkingV1"] == true,
        deflate: features["frameCodecs"]
            .as_array()
            .is_some_and(|codecs| codecs.iter().any(|codec| codec == DEFLATE_RAW)),
    }
}

fn bearer_safe(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

fn platform() -> &'static str {
    match std::env::consts::OS {
        "macos" | "linux" | "windows" | "ios" | "android" => std::env::consts::OS,
        _ => "unknown",
    }
}

async fn read(ws: &mut Direct, secret: Option<&str>) -> Result<Value, ConnectionError> {
    for _ in 0..64 {
        let Some(frame) = ws.next().await else {
            return Err(ConnectionError::Disconnected { code: None });
        };
        match frame.map_err(transport_error)? {
            Message::Text(text) => {
                let frame: Value =
                    serde_json::from_str(&text).map_err(|_| ConnectionError::InvalidHello)?;
                if frame["type"] == "hello.rejected" {
                    return Err(rejection(&frame, secret));
                }
                if frame["type"] == "session"
                    && frame["message"]["type"] == "status"
                    && frame["message"]["payload"]["status"] == "server_info"
                {
                    let mut frame = frame;
                    let info = frame["message"]["payload"].take();
                    let version = info["protocolVersion"]
                        .as_u64()
                        .ok_or(ConnectionError::InvalidHello)?;
                    if version != VERSION {
                        return Err(ConnectionError::UnsupportedVersion { server: version });
                    }
                    if !info["serverId"]
                        .as_str()
                        .is_some_and(|id| !id.trim().is_empty())
                    {
                        return Err(ConnectionError::InvalidHello);
                    }
                    return Ok(info);
                }
            }
            Message::Close(frame) => return Err(close_error(frame.as_ref())),
            Message::Ping(_) => ws.flush().await.map_err(transport_error)?,
            _ => (),
        }
    }
    Err(ConnectionError::InvalidHello)
}

fn rejection(frame: &Value, secret: Option<&str>) -> ConnectionError {
    let text = |value: &Value, limit| {
        value
            .as_str()
            .map(|value| sanitize(value, secret, limit))
            .filter(|value| !value.is_empty())
    };
    ConnectionError::Rejected {
        reason: text(&frame["reason"], 96).unwrap_or_else(|| "unspecified".into()),
        accepts: frame["accepts"]
            .as_array()
            .into_iter()
            .flatten()
            .take(16)
            .filter_map(|value| text(value, 48))
            .collect(),
        message: text(&frame["message"], 320),
    }
}

fn sanitize(value: &str, secret: Option<&str>, limit: usize) -> String {
    let redacted = secret
        .filter(|secret| !secret.is_empty() && value.contains(secret))
        .map(|secret| value.replace(secret, "[redacted]"));
    redacted
        .as_deref()
        .unwrap_or(value)
        .chars()
        .filter(|ch| !ch.is_control())
        .take(limit)
        .collect()
}

fn close_error(frame: Option<&CloseFrame>) -> ConnectionError {
    let code = frame.map(|frame| u16::from(frame.code));
    let message = frame.map(|frame| frame.reason.as_str()).unwrap_or("");
    match (code, message) {
        (_, "Password required") => rejection(
            &json!({"reason":"password_required","accepts":["password"]}),
            None,
        ),
        (_, "Incorrect password") => rejection(
            &json!({"reason":"incorrect_password","accepts":["password"]}),
            None,
        ),
        (Some(4003), _) | (_, "Incompatible protocol version") => {
            rejection(&json!({"reason":"incompatible_protocol"}), None)
        }
        (Some(4001), _) => ConnectionError::HelloTimeout,
        (Some(4002), _) => ConnectionError::InvalidHello,
        (Some(4401), _) => ConnectionError::Authentication,
        _ => ConnectionError::Disconnected { code },
    }
}

pub(crate) fn transport_error(error: Error) -> ConnectionError {
    if matches!(error, Error::Capacity(_)) {
        ConnectionError::MessageTooLarge
    } else {
        ConnectionError::Transport
    }
}
