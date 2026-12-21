//! The explicit lifecycle modes use one owner socket and never retry a request.
use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};
use uuid::Uuid;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const UNSUPPORTED: Failure = Failure(
    "DAEMON_LIFECYCLE_UNSUPPORTED",
    "The local daemon does not support this explicit terminal option.",
);
const RESTART_FAILED: Failure = Failure(
    "DAEMON_RESTART_NOT_CONFIRMED",
    "Daemon restart could not be confirmed. Check daemon status before retrying.",
);
const NOT_RUNNING: Failure = Failure(
    "DAEMON_NOT_RUNNING",
    "The selected daemon is not running. Use pilsner daemon start.",
);

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Stop,
    Restart,
}

impl Mode {
    fn request(self, id: &str) -> Value {
        match self {
            Self::Stop => json!({"type":self.kind(),"requestId":id,"keepTerminals":true}),
            Self::Restart => json!({"type":self.kind(),"requestId":id,"killTerminals":true}),
        }
    }

    fn kind(self) -> &'static str {
        match self {
            Self::Stop => "shutdown_server_request",
            Self::Restart => "restart_server_request",
        }
    }

    fn failure(self) -> Failure {
        match self {
            Self::Stop => STOP_FAILED,
            Self::Restart => RESTART_FAILED,
        }
    }

    fn supported(self, features: &Value) -> bool {
        match self {
            Self::Stop => features["pilsnerShutdownKeepTerminals"] == true,
            Self::Restart => {
                features["pilsnerRestartKeepTerminals"] == true
                    && features["terminalsSurviveRestart"] == true
            }
        }
    }

    fn reply(self, message: &Value, id: &str, client: &str) -> Outcome<()> {
        let status = match self {
            Self::Stop => "shutdown_requested",
            Self::Restart => "restart_requested",
        };
        let body = &message["payload"];
        if message["type"] == "status"
            && *body == json!({"status":status,"requestId":id,"clientId":client})
        {
            return Ok(());
        }
        if message["type"] != "rpc_error"
            || body["requestId"] != id
            || body["requestType"] != self.kind()
            || !body["error"].is_string()
        {
            return Err(self.failure());
        }
        Err(match body["code"].as_str() {
            Some("unsupported") => UNSUPPORTED,
            Some("access_denied") => Failure(
                "DAEMON_LIFECYCLE_ACCESS_DENIED",
                "The daemon denied this lifecycle request.",
            ),
            Some("terminal_cleanup_unavailable") if matches!(self, Self::Restart) => Failure(
                "TERMINAL_CLEANUP_UNAVAILABLE",
                "Terminal cleanup was refused. Inspect the running terminals.",
            ),
            Some("terminal_cleanup_unconfirmed") if matches!(self, Self::Restart) => Failure(
                "TERMINAL_CLEANUP_UNCONFIRMED",
                "Terminal cleanup could not be confirmed. Inspect the running terminals before retrying.",
            ),
            _ => self.failure(),
        })
    }
}

async fn send(socket: &mut Socket, body: Value) -> Result<()> {
    let frame = json!({"type":"session","message":body});
    socket.send(Message::Text(frame.to_string().into())).await?;
    Ok(())
}

async fn next_session(socket: &mut Socket) -> Result<Value> {
    loop {
        match socket.next().await.context("socket closed")?? {
            Message::Text(text) => {
                let mut frame: Value = serde_json::from_str(&text)?;
                ensure!(frame["type"] == "session" && frame["message"].is_object());
                return Ok(frame["message"].take());
            }
            Message::Ping(_) => socket.flush().await?,
            Message::Pong(_) => continue,
            _ => anyhow::bail!("unexpected lifecycle frame"),
        }
    }
}

async fn correlated(socket: &mut Socket, request: &str) -> Result<Value> {
    loop {
        let message = next_session(socket).await?;
        if message["payload"]["requestId"] == request {
            return Ok(message);
        }
    }
}

async fn ready(
    home: &Path,
    original: &Endpoint,
    addr: SocketAddr,
    client: &str,
    mode: Mode,
) -> Outcome<Socket> {
    timeout_at(Instant::now() + PROBE, async {
        let token = credential(home).map_err(|_| NOT_READY)?;
        let config = WebSocketConfig::default()
            .max_message_size(Some(1024 * 1024))
            .max_frame_size(Some(1024 * 1024));
        let (mut socket, _) =
            connect_async_with_config(format!("ws://{addr}/ws"), Some(config), true)
                .await
                .map_err(|_| NOT_READY)?;
        let hello = json!({
            "type":"hello","clientType":"cli","protocolVersion":1,"clientId":client,
            "auth":{"kind":"localCredential","token":token}
        });
        socket
            .send(Message::Text(hello.to_string().into()))
            .await
            .map_err(|_| NOT_READY)?;
        let message = next_session(&mut socket).await.map_err(|_| NOT_READY)?;
        let info = &message["payload"];
        if message["type"] != "status"
            || info["status"] != "server_info"
            || info["protocolVersion"] != 1
            || info["localCredentialAuth"] != true
            || info["serverId"] != original.server_id
        {
            return Err(NOT_READY);
        }
        if !mode.supported(&info["features"]) {
            return Err(UNSUPPORTED);
        }
        let request = Uuid::new_v4().to_string();
        send(
            &mut socket,
            json!({
                "type":"pilsner.request","action":"status","args":{},
                "requestId":request,"idempotencyKey":request,
            }),
        )
        .await
        .map_err(|_| NOT_READY)?;
        let message = correlated(&mut socket, &request)
            .await
            .map_err(|_| NOT_READY)?;
        let status = &message["payload"]["result"];
        if message["type"] != "pilsner.response"
            || status["status"] != "running"
            || status["pid"] != original.pid
            || status["serverId"] != original.server_id
            || !status["version"].is_string()
        {
            return Err(NOT_READY);
        }
        Ok(socket)
    })
    .await
    .map_err(|_| NOT_READY)?
}

fn replacement(original: &Endpoint, current: &Endpoint) -> Outcome<bool> {
    if current.server_id != original.server_id || current.listen != original.listen {
        Err(REPLACED)
    } else {
        Ok(current.pid > 1 && current.pid != original.pid)
    }
}

pub(super) async fn execute(home: &Path, mode: Mode, end: Instant) -> Outcome<Report> {
    if !owned(home)? {
        return Err(NOT_RUNNING);
    }
    if !desktop_owner(home) {
        return Err(UNSAFE);
    }
    let original = endpoint(home).map_err(|_| UNSAFE)?.ok_or(NOT_READY)?;
    let addr = original
        .listen
        .parse::<SocketAddr>()
        .map_err(|_| NOT_READY)?;
    if !addr.ip().is_loopback() {
        return Err(Failure(
            "DAEMON_LOCAL_LISTENER_REQUIRED",
            "This terminal option requires a loopback listener.",
        ));
    }
    if original.pid <= 1 || addr.port() == 0 || original.server_id.trim().is_empty() {
        return Err(NOT_READY);
    }
    let client = Uuid::new_v4().to_string();
    let mut socket = timeout_at(end, ready(home, &original, addr, &client, mode))
        .await
        .map_err(|_| NOT_READY)??;
    if !desktop_owner(home) || !owned(home)? || !matches_endpoint(home, &original) {
        return Err(REPLACED);
    }
    if Instant::now() >= end {
        return Err(NOT_READY);
    }

    // The supervisor acquires the lifecycle lock. The CLI must not take it or send a fallback.
    let id = Uuid::new_v4().to_string();
    timeout_at(end, async {
        send(&mut socket, mode.request(&id))
            .await
            .map_err(|_| mode.failure())?;
        let message = correlated(&mut socket, &id)
            .await
            .map_err(|_| mode.failure())?;
        mode.reply(&message, &id, &client)
    })
    .await
    .map_err(|_| mode.failure())??;
    drop(socket);

    while Instant::now() < end {
        let record = endpoint(home).map_err(|_| mode.failure())?;
        match mode {
            Mode::Stop => {
                if record
                    .as_ref()
                    .is_some_and(|ep| !same_endpoint(ep, &original))
                {
                    return Err(REPLACED);
                }
                if record.is_none() && !owned(home)? && endpoint(home).is_ok_and(|ep| ep.is_none())
                {
                    return Ok(Report {
                        view: json!({"action":"stopped","home":home,"pid":original.pid,
                            "forced":false,"usedLifecycleRpc":true,"keepTerminals":true}),
                        legacy: json!({"stopping":true}),
                        id: "stopped".into(),
                        text: format!(
                            "Stopped daemon at {}; terminals were kept.",
                            home.to_string_lossy().escape_debug()
                        ),
                    });
                }
            }
            Mode::Restart => {
                if let Some(ep) = record
                    && replacement(&original, &ep)?
                    && desktop_owner(home)
                    && let Some(ready) = probe(
                        home,
                        Some(ep.pid),
                        Some(&original.server_id),
                        end,
                        Listener::Loopback,
                    )
                    .await
                    && same_endpoint(&ep, &ready.endpoint)
                    && ready.still_current(home)
                {
                    let pid = ready.endpoint.pid;
                    return Ok(Report {
                        view: json!({"action":"restarted","target":home,"supervisorPid":null,
                            "previousWorkerPid":original.pid,"workerPid":pid,"acknowledged":true,
                            "killTerminals":true,"serverId":original.server_id,"listen":original.listen}),
                        legacy: ready.snapshot,
                        id: "restarted".into(),
                        text: format!(
                            "Restarted worker {} -> {pid} at {}; terminals were closed.",
                            original.pid,
                            home.to_string_lossy().escape_debug()
                        ),
                    });
                }
            }
        }
        pause(end).await;
    }
    Err(mode.failure())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acknowledgement_requires_the_exact_request_client_and_intent() {
        for (mode, status) in [
            (Mode::Restart, "restart_requested"),
            (Mode::Stop, "shutdown_requested"),
        ] {
            let mut msg = json!({"type":"status","payload":{
                "requestId":"request","clientId":"client","status":status,
            }});
            assert!(mode.reply(&msg, "request", "client").is_ok());
            assert!(mode.reply(&msg, "another", "client").is_err());
            assert!(mode.reply(&msg, "request", "another").is_err());
            msg["payload"]["status"] = json!("running");
            assert!(mode.reply(&msg, "request", "client").is_err());
        }
    }

    #[test]
    fn only_a_correlated_known_refusal_supersedes_uncertainty() {
        let mut msg = json!({"type":"rpc_error","payload":{
            "requestType":"restart_server_request","requestId":"request",
            "code":"terminal_cleanup_unavailable","error":"ignored peer text",
        }});
        let reject = |msg: &Value| {
            Mode::Restart
                .reply(msg, "request", "client")
                .err()
                .unwrap()
                .0
        };
        assert_eq!(reject(&msg), "TERMINAL_CLEANUP_UNAVAILABLE");
        msg["payload"]["requestType"] = json!("shutdown_server_request");
        assert_eq!(reject(&msg), "DAEMON_RESTART_NOT_CONFIRMED");
        msg["payload"]["requestType"] = json!("restart_server_request");
        msg["payload"]["requestId"] = json!("another");
        assert_eq!(reject(&msg), "DAEMON_RESTART_NOT_CONFIRMED");
    }

    #[test]
    fn restart_requires_the_teardown_capability_and_matches_replacement_identity() {
        let mut features = json!({"pilsnerRestartKeepTerminals":true});
        assert!(!Mode::Restart.supported(&features));
        features["terminalsSurviveRestart"] = json!(true);
        assert!(Mode::Restart.supported(&features));
        assert!(!Mode::Stop.supported(&features));
        let ep = |pid, server: &str, listen: &str| Endpoint {
            pid,
            server_id: server.into(),
            listen: listen.into(),
        };
        let original = ep(42, "one", "127.0.0.1:7878");
        assert!(matches!(replacement(&original, &original), Ok(false)));
        assert!(matches!(
            replacement(&original, &ep(43, "one", "127.0.0.1:7878")),
            Ok(true)
        ));
        assert!(replacement(&original, &ep(43, "two", &original.listen)).is_err());
        assert!(replacement(&original, &ep(43, "one", "127.0.0.1:7888")).is_err());
    }
}
