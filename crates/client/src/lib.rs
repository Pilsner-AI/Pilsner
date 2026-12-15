//! Rust SDK for Pilsner's direct development host protocol.
mod ssh;
pub use ssh::{SshTarget, serve_ssh_stdio};

use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{
    net::TcpStream,
    time::{Duration, timeout},
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message};
use uuid::Uuid;

type Direct = WebSocketStream<MaybeTlsStream<TcpStream>>;

enum Transport {
    Direct(Box<Direct>),
    Ssh(Box<ssh::Channel>),
}

pub struct Client {
    transport: Transport,
    pub info: Value,
}
pub enum Auth {
    Local(String),
    Password(String),
}
impl Client {
    pub async fn connect(url: &str, auth: Auth) -> Result<Self> {
        let (ws, _) = timeout(
            Duration::from_secs(8),
            tokio_tungstenite::connect_async(url),
        )
        .await??;
        let mut client = Self {
            transport: Transport::Direct(Box::new(ws)),
            info: Value::Null,
        };
        let credentials = match auth {
            Auth::Local(token) => json!({"kind":"localCredential","token":token}),
            Auth::Password(password) => json!({"kind":"password","password":password}),
        };
        client.send(json!({"type":"hello","clientId":Uuid::new_v4(),"clientType":"cli","protocolVersion":1,"auth":credentials})).await?;
        let hello = timeout(Duration::from_secs(10), client.recv()).await??;
        ensure!(
            hello["message"]["payload"]["status"] == "server_info",
            "connection refused: {}",
            hello["reason"].as_str().unwrap_or("missing server_info")
        );
        client.info = hello["message"]["payload"].clone();
        Ok(client)
    }

    /// Connect via OpenSSH and the remote account's local Pilsner CLI.
    pub async fn connect_ssh(target: &SshTarget, executable: &std::path::Path) -> Result<Self> {
        let mut channel = ssh::Channel::connect(target, executable)?;
        let ready = timeout(Duration::from_secs(12), channel.receive())
            .await
            .context("SSH Pilsner startup timed out")??;
        ensure!(
            ready["type"] == "pilsner.ssh.ready"
                && ready["version"] == 1
                && ready["serverInfo"]["status"] == "server_info"
                && ready["serverInfo"]["serverId"].is_string(),
            "remote command did not negotiate the Pilsner SSH protocol"
        );
        Ok(Self {
            transport: Transport::Ssh(Box::new(channel)),
            info: ready["serverInfo"].clone(),
        })
    }

    pub async fn close(mut self) -> Result<()> {
        match &mut self.transport {
            Transport::Direct(ws) => {
                timeout(Duration::from_secs(2), ws.as_mut().close(None)).await??
            }
            Transport::Ssh(channel) => channel.close().await?,
        }
        Ok(())
    }
    async fn send(&mut self, v: Value) -> Result<()> {
        match &mut self.transport {
            Transport::Direct(ws) => ws.send(Message::Text(v.to_string().into())).await?,
            Transport::Ssh(channel) => channel.send(&v).await?,
        }
        Ok(())
    }
    pub async fn recv(&mut self) -> Result<Value> {
        let Transport::Direct(ws) = &mut self.transport else {
            if let Transport::Ssh(channel) = &mut self.transport {
                return channel.receive().await;
            }
            unreachable!()
        };
        while let Some(m) = ws.next().await {
            match m? {
                Message::Text(t) => return Ok(serde_json::from_str(&t)?),
                Message::Close(_) => break,
                _ => {}
            }
        }
        anyhow::bail!("host disconnected")
    }
    pub async fn request(&mut self, action: &str, args: Value) -> Result<Value> {
        self.request_keyed(action, args, &Uuid::new_v4().to_string())
            .await
    }
    pub async fn request_keyed(&mut self, action: &str, args: Value, key: &str) -> Result<Value> {
        let id = Uuid::new_v4().to_string();
        self.send(json!({"type":"session","message":{"type":"pilsner.request","action":action,"args":args,"requestId":id,"idempotencyKey":key}})).await?;
        timeout(Duration::from_secs(60), async {
            loop {
                let frame = self.recv().await?;
                let m = &frame["message"];
                let p = &m["payload"];
                if p["requestId"] != id {
                    continue;
                }
                ensure!(
                    m["type"] == "pilsner.response",
                    "{}",
                    p["message"].as_str().unwrap_or("host rejected request")
                );
                return p.get("result").cloned().context("missing result");
            }
        })
        .await
        .context("request timed out; inspect the host before retrying")?
    }
}
