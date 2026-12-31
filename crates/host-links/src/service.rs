use crate::{
    Operation, Owner, Reachability, RegisteredHost, RelayEndpoint, Scope,
    protocol::{
        Credentials, Invitation, MAX_MESSAGE, Request, Response, Welcome, valid_id, valid_secret,
    },
    state::{Observation, SavedHost},
};
use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use pilsner_relay::protected::{self, Channel, Frame, Initiator, Kind, WireFrame};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{collections::HashSet, future::Future, sync::Arc, time::Duration};
use tokio::{
    net::TcpStream,
    task::JoinSet,
    time::{MissedTickBehavior, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};
use uuid::Uuid;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
const DEADLINE: Duration = Duration::from_secs(10);
const MAX_WIRE: usize = MAX_MESSAGE + 2048;
const MAX_SESSIONS: usize = 32;

#[derive(Clone, Copy, Debug)]
pub struct DeviceRevoked;

impl std::fmt::Display for DeviceRevoked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("device grant is invalid or revoked")
    }
}

impl std::error::Error for DeviceRevoked {}

/// An authenticated refusal is distinct from a lost reply after a write.
#[derive(Debug)]
pub struct OperationRefused;

impl std::fmt::Display for OperationRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("host link request failed (host_operation_failed)")
    }
}

impl std::error::Error for OperationRefused {}

#[derive(Clone, Debug)]
pub struct RequestContext {
    pub host_id: String,
    pub device_id: String,
    pub scope: Scope,
    /// Forward this key to Pilsner's idempotent host request path.
    pub key: String,
}

pub struct LinkClient {
    socket: ProtectedSocket,
    host: RegisteredHost,
    observation: Observation,
}

#[derive(Clone)]
pub struct RelayHost {
    owner: Owner,
    endpoint: RelayEndpoint,
}

impl LinkClient {
    pub fn host(&self) -> &RegisteredHost {
        &self.host
    }

    pub fn is_closed(&self) -> bool {
        self.socket.closed
    }

    /// Wait between requests for revocation or loss of the authenticated link.
    /// An unsolicited protected revocation is terminal; other idle records
    /// cannot become a later request's reply.
    pub async fn closed(&mut self) -> Result<()> {
        while !self.socket.closed {
            tokio::select! {
                received = self.socket.receive::<Response>() => {
                    self.socket.closed = true;
                    if matches!(received, Ok(Response::Error { id, code })
                        if id.is_nil() && code == "device_revoked")
                    {
                        return Err(DeviceRevoked.into());
                    }
                    break;
                }
                _ = tokio::time::sleep(Duration::from_secs(2)) => {
                    if self.observation.ensure_enabled().is_err() {
                        break;
                    }
                }
            }
        }
        self.socket.closed = true;
        Ok(())
    }

    /// Issues exactly one scoped request. After a failed or timed out request,
    /// reconnect before another request; no work is automatically retried.
    pub async fn request(&mut self, op: Operation) -> Result<Value> {
        op.validate()?;
        ensure!(
            self.host.scope.allows(&op),
            "device scope does not permit this operation"
        );
        ensure!(!self.socket.closed, "protected host link closed");
        if let Err(error) = self.observation.ensure_enabled() {
            self.socket.closed = true;
            return Err(error);
        }
        let may_write = matches!(
            &op,
            Operation::SendPrompt { .. } | Operation::QueuePrompt { .. }
        ) || matches!(&op, Operation::PairedMeasurement { request } | Operation::PairedAgent { request } | Operation::ManagedResearch { request } | Operation::ManagedHubResearch { request }
            if matches!(request["action"].as_str(), Some("launch" | "cancel")))
            || matches!(&op, Operation::Swarm { request } if matches!(request["type"].as_str(),
            Some("workspace.swarm.control.request" | "workspace.swarm.node.request")))
            || matches!(&op, Operation::Experiment { request } if matches!(request["type"].as_str(),
            Some("workspace.experiment.create.request" | "workspace.experiment.control.request" | "workspace.experiment.decision.request")));
        let id = Uuid::new_v4();
        let attempt = timeout(DEADLINE, async {
            self.socket.send(&Request { id, op }).await?;
            self.socket.receive::<Response>().await
        })
        .await;
        // Do not publish a reply after local authority changes. A write may
        // already have run, so report an unknown outcome rather than a refusal.
        if self.observation.ensure_enabled().is_err() {
            self.socket.closed = true;
            anyhow::bail!("host link outcome unknown; reconnect before sending new work");
        }
        match attempt {
            Ok(Ok(Response::Result { id: got, value })) if got == id => {
                self.observation.record(Reachability::RecentlyReachable);
                Ok(value)
            }
            Ok(Ok(Response::Error { id: got, code }))
                if (got == id || got.is_nil()) && code == "device_revoked" =>
            {
                self.socket.closed = true;
                self.observation.record(Reachability::RecentAttemptFailed);
                let revoked = anyhow::Error::new(DeviceRevoked);
                Err(if may_write {
                    revoked
                        .context("host link outcome unknown; check the paired host before retrying")
                } else {
                    revoked
                })
            }
            Ok(Ok(Response::Error { id: got, code })) if got == id => {
                if code == "host_outcome_unknown" {
                    self.socket.closed = true;
                    self.observation.record(Reachability::RecentAttemptFailed);
                } else {
                    self.observation.record(Reachability::RecentlyReachable);
                }
                if code == "host_operation_failed" {
                    return Err(OperationRefused.into());
                }
                anyhow::bail!("host link request failed ({code})");
            }
            _ => {
                self.socket.closed = true;
                self.observation.record(Reachability::RecentAttemptFailed);
                anyhow::bail!("host link outcome unknown; reconnect before sending new work");
            }
        }
    }

    pub async fn close(mut self) -> Result<()> {
        timeout(DEADLINE, self.socket.raw.close(None)).await??;
        Ok(())
    }

    pub(crate) async fn redeem(
        invite: &Invitation,
        name: &str,
        expected_scope: Option<Scope>,
    ) -> Result<SavedHost> {
        timeout(DEADLINE, async {
            let mut socket = initiate(&invite.relay, &invite.host_id, &invite.key).await?;
            socket
                .send(&Credentials::Redeem {
                    secret: invite.secret.clone(),
                    name: name.to_owned(),
                    expected_scope,
                })
                .await?;
            let welcome = socket.receive::<Welcome>().await?;
            // The relay can close the opposite lane before draining its
            // output queue, so acknowledge before the host tears it down.
            socket.send(&true).await?;
            let Welcome::Grant {
                id,
                secret,
                scope,
                host_id,
            } = welcome
            else {
                anyhow::bail!("invitation was rejected or already used");
            };
            ensure!(
                host_id == invite.host_id
                    && valid_id(&id).is_ok()
                    && valid_secret(&secret)
                    && expected_scope.is_none_or(|expected| expected == scope),
                "invalid host link grant"
            );
            Ok(SavedHost {
                info: RegisteredHost {
                    id: host_id,
                    relay: invite.relay.clone(),
                    device_id: id,
                    scope,
                    label: None,
                    enabled: true,
                },
                key: invite.key,
                secret,
            })
        })
        .await
        .context("pairing timed out; if the invitation was consumed, ask the owner for a new one")?
    }

    pub(crate) async fn authenticate(saved: SavedHost, observation: Observation) -> Result<Self> {
        let attempt = timeout(DEADLINE, async {
            observation.ensure_enabled()?;
            let mut socket = initiate(&saved.info.relay, &saved.info.id, &saved.key).await?;
            observation.ensure_enabled()?;
            socket
                .send(&Credentials::Device {
                    id: saved.info.device_id.clone(),
                    secret: saved.secret,
                })
                .await?;
            let (scope, host_id) = match socket.receive::<Welcome>().await? {
                Welcome::Authenticated { scope, host_id } => (scope, host_id),
                Welcome::Denied => return Err(DeviceRevoked.into()),
                Welcome::Grant { .. } => anyhow::bail!("unexpected reply to device authentication"),
            };
            ensure!(
                host_id == saved.info.id && scope == saved.info.scope,
                "unexpected host or grant scope"
            );
            observation.ensure_enabled()?;
            Ok(socket)
        })
        .await
        .context("host link connection timed out")
        .flatten();
        observation.record(if attempt.is_ok() {
            Reachability::RecentlyReachable
        } else {
            Reachability::RecentAttemptFailed
        });
        Ok(Self {
            socket: attempt?,
            host: saved.info,
            observation,
        })
    }
}

impl RelayHost {
    pub fn new(owner: Owner, endpoint: RelayEndpoint) -> Self {
        Self { owner, endpoint }
    }

    /// Starts the explicitly configured outbound relay connection and keeps its
    /// v2 control lane connected until shutdown. Device requests are served
    /// by the provided native host handler; relay frames are never trusted.
    pub async fn serve<F, Fut, Shutdown>(&self, shutdown: Shutdown, service: F) -> Result<()>
    where
        F: Fn(RequestContext, Operation) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value>> + Send + 'static,
        Shutdown: Future<Output = ()>,
    {
        let handler = Arc::new(service);
        let mut backoff = Duration::from_millis(200);
        tokio::pin!(shutdown);
        loop {
            let start = tokio::time::Instant::now();
            tokio::select! {
                _=&mut shutdown=>return Ok(()),
                _=self.control(handler.clone())=>{}
            }
            if start.elapsed() > Duration::from_secs(10) {
                backoff = Duration::from_millis(200);
            }
            tokio::select! {
                _=&mut shutdown=>return Ok(()),
                _=tokio::time::sleep(backoff)=>{}
            }
            backoff = (backoff * 2).min(Duration::from_secs(5));
        }
    }

    async fn control<F, Fut>(&self, service: Arc<F>) -> Result<()>
    where
        F: Fn(RequestContext, Operation) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value>> + Send + 'static,
    {
        let mut control = timeout(
            DEADLINE,
            connect(self.endpoint.route(self.owner.server_id(), true, None)),
        )
        .await??;
        let mut keepalive = tokio::time::interval(Duration::from_secs(5));
        keepalive.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut peers = JoinSet::new();
        let mut active = HashSet::new();
        let mut last_received = tokio::time::Instant::now();
        loop {
            tokio::select! {
                finished=peers.join_next(), if !peers.is_empty()=>{
                    if let Some(Ok(id))=finished { active.remove(&id); }
                }
                _=keepalive.tick()=>{
                    ensure!(last_received.elapsed()<=Duration::from_secs(15),"relay control lane heartbeat expired");
                    timeout(DEADLINE,control.send(Message::Text(r#"{"type":"ping"}"#.into()))).await??;
                }
                frame=next(&mut control)=>{
                    let Message::Text(frame)=frame? else { continue; };
                    if frame.len()>24*1024 { continue; }
                    let Ok(request)=serde_json::from_str::<Value>(&frame) else { continue; };
                    last_received=tokio::time::Instant::now();
                    let ids:Vec<&str>=match request["type"].as_str() {
                        Some("sync")=>request["connectionIds"].as_array().into_iter().flatten()
                            .filter_map(Value::as_str).take(256).collect(),
                        Some("connected")=>request["connectionId"].as_str().into_iter().collect(),
                        _=>Vec::new(),
                    };
                    for id in ids {
                        if active.len()>=MAX_SESSIONS { break; }
                        if !id.starts_with("pl_") || valid_id(id).is_err() || !active.insert(id.to_owned()) { continue; }
                        let server=self.clone();
                        let service=service.clone();
                        let id=id.to_owned();
                        peers.spawn(async move {
                            let _=server.device(&id,service).await;
                            id
                        });
                    }
                }
            }
        }
    }

    async fn device<F, Fut>(&self, connection: &str, service: Arc<F>) -> Result<()>
    where
        F: Fn(RequestContext, Operation) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value>> + Send + 'static,
    {
        let (mut socket, device, scope) = timeout(DEADLINE, async {
            let mut raw = connect(self.endpoint.route(
                self.owner.server_id(),
                true,
                Some(connection),
            ))
            .await?;
            let Message::Text(hello) = next(&mut raw).await? else {
                anyhow::bail!("expected protected hello");
            };
            let (channel, ready) = protected::accept(self.owner.private_key(), &hello)?;
            raw.send(Message::Text(ready.into())).await?;
            let mut socket = ProtectedSocket {
                raw,
                channel,
                closed: false,
            };
            let credentials: Credentials = socket.receive().await?;
            let host_id = self.owner.server_id().to_owned();
            match credentials {
                Credentials::Redeem {
                    secret,
                    name,
                    expected_scope,
                } => {
                    match self
                        .owner
                        .redeem(&self.endpoint, &secret, &name, expected_scope)
                    {
                        Ok((id, secret, scope)) => {
                            socket
                                .send(&Welcome::Grant {
                                    id,
                                    secret,
                                    scope,
                                    host_id,
                                })
                                .await?
                        }
                        Err(_) => socket.send(&Welcome::Denied).await?,
                    }
                    ensure!(
                        socket.receive::<bool>().await?,
                        "missing pairing acknowledgment"
                    );
                    anyhow::bail!("pairing session completed");
                }
                Credentials::Device { id, secret } => match self.owner.authenticate(&id, &secret) {
                    Ok(scope) => {
                        socket
                            .send(&Welcome::Authenticated { scope, host_id })
                            .await?;
                        Ok((socket, id, scope))
                    }
                    Err(_) => {
                        socket.send(&Welcome::Denied).await?;
                        anyhow::bail!("device authentication failed");
                    }
                },
            }
        })
        .await??;
        let mut check = tokio::time::interval(Duration::from_secs(2));
        check.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            let request: Request = tokio::select! {
                _=check.tick()=> {
                    if !self.owner.active(&device)? {
                        let _ = timeout(DEADLINE, socket.send(&failed(Uuid::nil(), "device_revoked"))).await;
                        break;
                    }
                    continue;
                }
                received=socket.receive()=>received?,
            };
            let id = request.id;
            if !self.owner.active(&device)? {
                let _ = timeout(DEADLINE, socket.send(&failed(id, "device_revoked"))).await;
                break;
            }
            let response = if request.op.validate().is_err() {
                failed(id, "invalid_request")
            } else if !scope.allows(&request.op) {
                failed(id, "scope_denied")
            } else {
                let context = RequestContext {
                    host_id: self.owner.server_id().to_owned(),
                    device_id: device.clone(),
                    scope,
                    key: format!("host-link-{device}-{id}"),
                };
                match timeout(DEADLINE, service(context, request.op)).await {
                    Ok(Ok(value)) => match serde_json::to_vec(&value) {
                        Ok(encoded) if encoded.len() <= MAX_MESSAGE - 256 => {
                            Response::Result { id, value }
                        }
                        _ => failed(id, "reply_too_large"),
                    },
                    Ok(Err(_)) => failed(id, "host_operation_failed"),
                    Err(_) => failed(id, "host_outcome_unknown"),
                }
            };
            if !self.owner.active(&device)? {
                // Revocation during the handler cannot undo its effects, but
                // it must prevent the response from leaving this host.
                let _ = timeout(DEADLINE, socket.send(&failed(id, "device_revoked"))).await;
                break;
            }
            timeout(DEADLINE, socket.send(&response)).await??;
        }
        Ok(())
    }
}

fn failed(id: Uuid, code: &str) -> Response {
    Response::Error {
        id,
        code: code.to_owned(),
    }
}

async fn connect(url: String) -> Result<Socket> {
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_WIRE))
        .max_frame_size(Some(MAX_WIRE))
        .write_buffer_size(8 * 1024)
        .max_write_buffer_size(MAX_WIRE + 16 * 1024);
    let (socket, _) = connect_async_with_config(url, Some(config), true)
        .await
        .context("connect configured relay")?;
    Ok(socket)
}

async fn initiate(relay: &RelayEndpoint, host: &str, key: &[u8; 32]) -> Result<ProtectedSocket> {
    let route = format!("pl_{}", Uuid::new_v4().simple());
    let mut raw = connect(relay.route(host, false, Some(&route))).await?;
    let (init, hello) = Initiator::start(key, true)?;
    raw.send(Message::Text(hello.into())).await?;
    let Message::Text(ready) = next(&mut raw).await? else {
        anyhow::bail!("expected protected reply")
    };
    Ok(ProtectedSocket {
        raw,
        channel: init.finish(&ready)?,
        closed: false,
    })
}

async fn next(socket: &mut Socket) -> Result<Message> {
    loop {
        let msg = socket.next().await.context("relay disconnected")??;
        match msg {
            Message::Text(_) | Message::Binary(_) => return Ok(msg),
            Message::Close(_) => anyhow::bail!("relay route closed"),
            Message::Ping(_) => timeout(DEADLINE, socket.flush()).await??,
            _ => (),
        }
    }
}

struct ProtectedSocket {
    raw: Socket,
    channel: Channel,
    closed: bool,
}

impl ProtectedSocket {
    async fn send(&mut self, value: &impl Serialize) -> Result<()> {
        ensure!(!self.closed, "protected host link closed");
        let bytes = serde_json::to_vec(value)?;
        ensure!(
            bytes.len() <= MAX_MESSAGE,
            "protected request exceeds message limit"
        );
        let wire = self.channel.encode(&Frame {
            kind: Kind::Text,
            bytes,
        })?;
        self.raw
            .send(match wire {
                WireFrame::Binary(bytes) => Message::Binary(bytes.into()),
                WireFrame::Text(text) => Message::Text(text.into()),
            })
            .await?;
        Ok(())
    }

    async fn receive<T: DeserializeOwned>(&mut self) -> Result<T> {
        ensure!(!self.closed, "protected host link closed");
        let frame = match next(&mut self.raw).await? {
            Message::Text(text) => WireFrame::Text(text.to_string()),
            Message::Binary(bytes) => WireFrame::Binary(bytes.to_vec()),
            _ => unreachable!(),
        };
        let record = self.channel.decode(frame)?;
        ensure!(
            record.kind == Kind::Text && record.bytes.len() <= MAX_MESSAGE,
            "invalid protected host message"
        );
        serde_json::from_slice(&record.bytes)
            .map_err(|_| anyhow::anyhow!("invalid protected host message"))
    }
}
