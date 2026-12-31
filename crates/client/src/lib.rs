//! Rust SDK for Pilsner's direct development host protocol.
mod direct;
mod finish;
mod hello;
mod ssh;
mod stream;
pub use finish::{FinishReply, FinishStatus};
pub use hello::ConnectionError;
pub use ssh::{SshTarget, serve_ssh_stdio};
pub use stream::AgentStreamDisconnected;
pub use tokio_tungstenite::tungstenite::Bytes;

use anyhow::{Context, Result, ensure};
use pilsner_frame_transport::Frame;
use serde_json::{Value, json};
use tokio::{
    net::TcpStream,
    time::{Duration, timeout},
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use uuid::Uuid;

type Direct = WebSocketStream<MaybeTlsStream<TcpStream>>;

enum Transport {
    Direct(Box<direct::Session>),
    Ssh(Box<ssh::Channel>),
}

pub struct Client {
    transport: Transport,
    direct_id: Option<Uuid>,
    pub info: Value,
}
pub enum Auth {
    None,
    Local(String),
    Password(String),
}

/// A correlated host rejection, distinct from a transport failure.
#[derive(Debug)]
pub struct HostRejection {
    pub code: Option<String>,
    message: String,
}

impl std::fmt::Display for HostRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HostRejection {}

/// One complete application message. WebSocket control frames are handled by the transport.
#[derive(Debug, PartialEq)]
pub enum Incoming {
    Json(Value),
    Binary(Bytes),
}

impl Client {
    pub async fn connect(url: &str, auth: Auth) -> Result<Self> {
        let (ws, info, id) = hello::connect(url, auth).await?;
        let framing = hello::framing(&info);
        Ok(Self {
            transport: Transport::Direct(Box::new(direct::Session::new(ws, framing))),
            direct_id: Some(id),
            info,
        })
    }

    /// The exact client ID sent in this socket's hello. An SSH bridge owns its own hello.
    pub fn direct_client_id(&self) -> Option<Uuid> {
        self.direct_id
    }

    /// Connect via OpenSSH and the remote account's local Pilsner CLI.
    pub async fn connect_ssh(target: &SshTarget, executable: &std::path::Path) -> Result<Self> {
        let mut channel = ssh::Channel::connect(target, executable)?;
        let ready = async {
            let Incoming::Json(ready) = timeout(Duration::from_secs(12), channel.receive())
                .await
                .context("SSH Pilsner startup timed out")??
            else {
                anyhow::bail!("SSH peer did not send a readiness record");
            };
            ensure!(
                ready["type"] == "pilsner.ssh.ready"
                    && ready["version"] == 1
                    && ready["serverInfo"]["status"] == "server_info"
                    && ready["serverInfo"]["serverId"].is_string(),
                "remote command did not negotiate the Pilsner SSH protocol"
            );
            if ready["terminalBinary"] == 1 {
                channel.enable_terminals().await?;
            }
            Ok(ready)
        }
        .await;
        let ready = match ready {
            Ok(frame) => frame,
            Err(error) => {
                let _ = channel.close().await;
                return Err(error);
            }
        };
        Ok(Self {
            transport: Transport::Ssh(Box::new(channel)),
            direct_id: None,
            info: ready["serverInfo"].clone(),
        })
    }

    pub async fn close(mut self) -> Result<()> {
        match &mut self.transport {
            Transport::Direct(session) => {
                timeout(Duration::from_secs(2), session.close()).await??
            }
            Transport::Ssh(channel) => channel.close().await?,
        }
        Ok(())
    }
    async fn send(&mut self, v: Value) -> Result<()> {
        match &mut self.transport {
            Transport::Direct(session) => {
                let text = v.to_string();
                ensure!(
                    text.len() <= hello::MAX_MESSAGE_SIZE,
                    "session message exceeds the 100 MiB WebSocket limit"
                );
                session.send(Frame::Text(text)).await?;
            }
            Transport::Ssh(channel) => channel.send(&v).await?,
        }
        Ok(())
    }
    /// Send an implementation-specific inner session message; read replies with `recv`.
    pub async fn send_session(&mut self, message: Value) -> Result<()> {
        ensure!(
            message["type"]
                .as_str()
                .is_some_and(|kind| !kind.is_empty()),
            "session message requires a type"
        );
        self.send(json!({"type":"session","message":message})).await
    }
    /// Whether the transport can carry terminal frames. Host permissions still apply.
    pub fn supports_terminal_frames(&self) -> bool {
        match &self.transport {
            Transport::Direct(_) => true,
            Transport::Ssh(channel) => channel.terminals(),
        }
    }

    /// Send a binary protocol message. Negotiated SSH sessions accept terminal input and resize.
    pub async fn send_binary(&mut self, frame: impl Into<Bytes>) -> Result<()> {
        let frame = frame.into();
        let session = match &mut self.transport {
            Transport::Ssh(channel) => return channel.send_binary(&frame).await,
            Transport::Direct(session) => session,
        };
        ensure!(
            frame.len() <= hello::MAX_MESSAGE_SIZE,
            "binary message exceeds the 100 MiB WebSocket limit"
        );
        session.send(Frame::Binary(frame)).await
    }

    /// Read JSON and binary messages in wire order without copying binary payloads.
    /// Use a dedicated connection for streams: JSON-only RPC helpers consume intervening frames.
    pub async fn recv_frame(&mut self) -> Result<Incoming> {
        match &mut self.transport {
            Transport::Ssh(channel) => channel.receive().await,
            Transport::Direct(session) => match session.receive().await? {
                Frame::Text(text) => Ok(Incoming::Json(serde_json::from_str(&text)?)),
                Frame::Binary(bytes) => Ok(Incoming::Binary(bytes)),
            },
        }
    }

    /// Read the next JSON message, discarding binary payloads for legacy callers.
    pub async fn recv(&mut self) -> Result<Value> {
        loop {
            if let Incoming::Json(value) = self.recv_frame().await? {
                return Ok(value);
            }
        }
    }
    pub async fn request(&mut self, action: &str, args: Value) -> Result<Value> {
        self.request_keyed(action, args, &Uuid::new_v4().to_string())
            .await
    }
    pub async fn request_keyed(&mut self, action: &str, args: Value, key: &str) -> Result<Value> {
        self.request_observing(action, args, key, &mut |_| {})
            .await?
    }

    // The outer result reports transport/deadline failure. The inner result is
    // a correlated response, including a host rejection.
    async fn request_observing(
        &mut self,
        action: &str,
        args: Value,
        key: &str,
        observe: &mut impl FnMut(&Value),
    ) -> Result<Result<Value>> {
        let id = Uuid::new_v4().to_string();
        self.send(json!({"type":"session","message":{"type":"pilsner.request","action":action,"args":args,"requestId":id,"idempotencyKey":key}})).await?;
        // Both operations allow five minutes plus time for the acknowledgment.
        let reply_timeout = if matches!(action, "voice.speak" | "project.clone") {
            310
        } else {
            60
        };
        timeout(Duration::from_secs(reply_timeout), async {
            loop {
                let frame = self.recv().await?;
                let m = &frame["message"];
                let p = &m["payload"];
                if p["requestId"] != id {
                    observe(&frame);
                    continue;
                }
                return Ok(if m["type"] == "pilsner.response" {
                    p.get("result").cloned().context("missing result")
                } else {
                    Err(HostRejection {
                        code: p["code"].as_str().map(str::to_owned),
                        message: p["message"]
                            .as_str()
                            .unwrap_or("host rejected request")
                            .to_owned(),
                    }
                    .into())
                });
            }
        })
        .await
        .context("request timed out; inspect the host before retrying")?
    }
}
