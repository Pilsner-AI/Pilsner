use crate::settings::{FRAME_OVERHEAD, Limits, MAX_FRAME};
use axum::{
    Router,
    extract::{
        Query, State, WebSocketUpgrade,
        ws::{CloseFrame, Message, WebSocket},
    },
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch},
    time::{Instant, MissedTickBehavior},
};

const MAX_ROUTES: usize = 256;
const MAX_PEERS: usize = 16;
const ATTACH_NUDGE: Duration = Duration::from_secs(10);
const ATTACH_GRACE: Duration = Duration::from_secs(5);
const ATTACH_SWEEP: Duration = Duration::from_secs(1);

type Pages = Arc<Mutex<HashMap<String, Session>>>;

#[derive(Clone)]
struct Relay {
    limits: Limits,
    pages: Pages,
    admission: Arc<Semaphore>,
    bytes: Arc<Semaphore>,
    sequence: Arc<AtomicU64>,
}

#[derive(Deserialize)]
struct Upgrade {
    role: String,
    #[serde(rename = "serverId")]
    server_id: String,
    #[serde(rename = "connectionId")]
    connection_id: Option<String>,
    v: Option<String>,
}

#[derive(Clone)]
enum Route {
    Legacy(String, bool),
    Control(String),
    Data(String, String),
    Client(String, String),
}

impl Route {
    fn session(&self) -> &str {
        match self {
            Self::Legacy(id, _) | Self::Control(id) | Self::Data(id, _) | Self::Client(id, _) => id,
        }
    }
}

#[derive(Default)]
struct Session {
    server: Option<Peer>,
    client: Option<Peer>,
    connections: BTreeMap<String, Connection>,
}

#[derive(Default)]
struct Connection {
    data: Option<Peer>,
    clients: HashMap<u64, Peer>,
    pending: VecDeque<Pending>,
    pending_bytes: usize,
    attachment: Option<Attachment>,
}

struct Pending {
    source: u64,
    len: usize,
    deadline: Option<Instant>,
    frame: Arc<Frame>,
}

impl Connection {
    fn discard_pending(&mut self, source: u64) {
        self.pending.retain(|item| {
            if item.source == source {
                self.pending_bytes -= item.len;
                false
            } else {
                true
            }
        });
    }

    fn expire_pending(&mut self, now: Instant) {
        while let Some(item) = self
            .pending
            .iter()
            .find(|item| item.deadline.is_some_and(|end| now >= end))
        {
            let source = item.source;
            if let Some(peer) = self.clients.get(&source) {
                peer.close(1013, "Data route unavailable");
            }
            self.discard_pending(source);
        }
    }
}

enum Attachment {
    NudgeAt(Instant),
    ResetAt(Instant),
}

struct Frame {
    message: Message,
    _memory: Option<OwnedSemaphorePermit>,
}

#[derive(Clone)]
struct Peer {
    id: u64,
    sender: mpsc::Sender<Arc<Frame>>,
    close: watch::Sender<Option<Closing>>,
}

#[derive(Clone)]
struct Closing {
    frame: CloseFrame,
    drain: bool,
}

impl Peer {
    fn push(&self, frame: Arc<Frame>) -> bool {
        if self.sender.try_send(frame).is_err() {
            self.close(1013, "Relay slow peer");
            false
        } else {
            true
        }
    }
    fn close(&self, code: u16, reason: &'static str) {
        self.finish(code, reason, false);
    }

    fn finish(&self, code: u16, reason: &'static str, drain: bool) {
        self.close.send_if_modified(|slot| {
            if slot.is_some() {
                return false;
            }
            *slot = Some(Closing {
                frame: CloseFrame {
                    code,
                    reason: reason.into(),
                },
                drain,
            });
            true
        });
    }
}

pub fn relay() -> Router {
    relay_with_limits(Limits::default())
}

pub fn relay_with_limits(limits: Limits) -> Router {
    let state = Relay {
        limits,
        pages: Default::default(),
        admission: Arc::new(Semaphore::new(limits.connections)),
        bytes: Arc::new(Semaphore::new(limits.ingress)),
        sequence: Arc::new(AtomicU64::new(1)),
    };
    Router::new()
        .route("/ws", get(upgrade))
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(|| async { "ok" }))
        .with_state(state)
}

async fn upgrade(State(relay): State<Relay>, uri: Uri, ws: WebSocketUpgrade) -> Response {
    if uri.query().is_some_and(|raw| !valid_query_encoding(raw)) {
        return (StatusCode::BAD_REQUEST, "invalid relay query encoding").into_response();
    }
    let Query(query) = match Query::<Upgrade>::try_from_uri(&uri) {
        Ok(query) => query,
        Err(rejection) => return rejection.into_response(),
    };
    let (version, server) = (
        query.v.as_deref().unwrap_or_default().trim(),
        query.server_id,
    );
    let connection = query.connection_id.as_deref().unwrap_or_default().trim();
    if server.is_empty() || server.len() > 256 || (version == "2" && connection.len() > 256) {
        return (StatusCode::BAD_REQUEST, "invalid relay route").into_response();
    }
    let route = match (version, query.role.as_str()) {
        ("" | "1", "server" | "client") => {
            Route::Legacy(format!("1:{server}"), query.role == "server")
        }
        ("2", "server") if connection.is_empty() => Route::Control(format!("2:{server}")),
        ("2", "server") => Route::Data(format!("2:{server}"), connection.to_owned()),
        ("2", "client") => {
            let id = if connection.is_empty() {
                format!("conn_{}", uuid::Uuid::new_v4().simple())
            } else {
                connection.to_owned()
            };
            Route::Client(format!("2:{server}"), id)
        }
        _ => return (StatusCode::BAD_REQUEST, "unsupported relay version or role").into_response(),
    };
    let Ok(permit) = relay.admission.clone().try_acquire_owned() else {
        return (StatusCode::SERVICE_UNAVAILABLE, "relay connection capacity").into_response();
    };
    ws.max_frame_size(MAX_FRAME)
        .max_message_size(MAX_FRAME)
        .write_buffer_size(32 * 1024)
        .max_write_buffer_size(MAX_FRAME + 64 * 1024)
        .on_upgrade(move |socket| serve(socket, relay, route, permit))
}

fn valid_query_encoding(raw: &str) -> bool {
    if !raw.contains('%') {
        return true;
    }
    // Form decoding is lossy on invalid UTF-8. Check the bytes first so
    // malformed encodings cannot become valid routing keys.
    fn hex(byte: Option<u8>) -> Option<u8> {
        char::from(byte?).to_digit(16).map(|digit| digit as u8)
    }
    let mut bytes = raw.bytes();
    let mut decoded = Vec::with_capacity(raw.len());
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let (Some(high), Some(low)) = (hex(bytes.next()), hex(bytes.next())) else {
                return false;
            };
            decoded.push((high << 4) | low);
        } else {
            decoded.push(byte);
        }
    }
    std::str::from_utf8(&decoded).is_ok()
}

async fn serve(mut socket: WebSocket, relay: Relay, route: Route, _permit: OwnedSemaphorePermit) {
    let (sender, mut output) = mpsc::channel(64);
    let (close, mut closing) = watch::channel(None);
    let peer = Peer {
        id: relay.sequence.fetch_add(1, Ordering::Relaxed),
        sender,
        close,
    };
    if !relay.join(&route, &peer) {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: 1013,
                reason: "Relay route capacity".into(),
            })))
            .await;
        return;
    }
    let mut waiting_until = None;
    let mut attachments = tokio::time::interval_at(Instant::now() + ATTACH_SWEEP, ATTACH_SWEEP);
    attachments.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = closing.changed() => {
                let disposition = { closing.borrow_and_update().clone() };
                let _ = tokio::time::timeout(Duration::from_secs(2), async {
                    if disposition.as_ref().is_some_and(|close| close.drain) {
                        // The final protected notice and EOF can arrive in one
                        // read. Forward the already queued frames before EOF.
                        output.close();
                        while let Some(frame) = output.recv().await {
                            socket.send(frame.message.clone()).await?;
                        }
                    }
                    socket.send(Message::Close(disposition.map(|close| close.frame))).await
                }).await;
                break;
            }
            _ = attachments.tick(), if matches!(route, Route::Control(_)) => {
                relay.heal_control(&route, peer.id, Instant::now());
            }
            _ = async { tokio::time::sleep_until(waiting_until.unwrap()).await }, if waiting_until.is_some() => {
                relay.expire_pending(&route);
                waiting_until = None;
            }
            inbound = socket.recv() => match inbound {
                Some(Ok(Message::Text(text))) => {
                    let deadline = relay.deliver(&route, &peer, Message::Text(text));
                    waiting_until = waiting_until.or(deadline);
                }
                Some(Ok(Message::Binary(bytes))) => {
                    let deadline = relay.deliver(&route, &peer, Message::Binary(bytes));
                    waiting_until = waiting_until.or(deadline);
                }
                Some(Ok(Message::Ping(payload))) => {
                    if !matches!(tokio::time::timeout(Duration::from_secs(5), socket.send(Message::Pong(payload))).await, Ok(Ok(()))) { break; }
                }
                Some(Ok(Message::Pong(_))) => {}
                _ => break,
            },
            outbound = output.recv() => {
                let Some(outbound) = outbound else { break };
                if !matches!(tokio::time::timeout(Duration::from_secs(5), socket.send(outbound.message.clone())).await, Ok(Ok(()))) { break; }
            }
        }
    }
    relay.leave(&route, peer.id);
}

fn control(peer: Option<&Peer>, value: serde_json::Value) {
    if let Some(peer) = peer {
        peer.push(Arc::new(Frame {
            message: Message::Text(value.to_string().into()),
            _memory: None,
        }));
    }
}

fn sync_control(session: &Session) {
    let ids: Vec<_> = session
        .connections
        .iter()
        .filter(|(_, connection)| !connection.clients.is_empty())
        .map(|(id, _)| id)
        .collect();
    control(
        session.server.as_ref(),
        json!({"type":"sync","connectionIds":ids}),
    );
}

fn replace(slot: &mut Option<Peer>, peer: &Peer) {
    if let Some(old) = slot.replace(peer.clone()) {
        old.close(1008, "Replaced by new connection");
    }
}
fn clear(slot: &mut Option<Peer>, id: u64) -> bool {
    if slot.as_ref().is_some_and(|peer| peer.id == id) {
        *slot = None;
        true
    } else {
        false
    }
}

impl Relay {
    fn join(&self, route: &Route, peer: &Peer) -> bool {
        let mut pages = self.pages.lock().unwrap_or_else(|e| e.into_inner());
        let session = pages.entry(route.session().to_owned()).or_default();
        match route {
            Route::Legacy(_, server) => replace(
                if *server {
                    &mut session.server
                } else {
                    &mut session.client
                },
                peer,
            ),
            Route::Control(_) => {
                replace(&mut session.server, peer);
                // The new control receives its own full attachment window.
                let nudge = Instant::now() + ATTACH_NUDGE;
                for connection in session.connections.values_mut() {
                    if !connection.clients.is_empty() && connection.data.is_none() {
                        connection.attachment = Some(Attachment::NudgeAt(nudge));
                    }
                }
                sync_control(session);
            }
            Route::Data(_, id) => {
                if session.connections.len() >= MAX_ROUTES && !session.connections.contains_key(id)
                {
                    return false;
                }
                let connection = session.connections.entry(id.clone()).or_default();
                // An attach racing an elapsed timer must not forward an expired frame.
                connection.expire_pending(Instant::now());
                replace(&mut connection.data, peer);
                connection.attachment = None;
                while let Some(item) = connection.pending.pop_front() {
                    if !peer.push(item.frame) {
                        break;
                    }
                }
                connection.pending.clear();
                connection.pending_bytes = 0;
            }
            Route::Client(_, id) => {
                if session.connections.len() >= MAX_ROUTES && !session.connections.contains_key(id)
                {
                    return false;
                }
                let connection = session.connections.entry(id.clone()).or_default();
                if connection.clients.len() >= MAX_PEERS {
                    return false;
                }
                if connection.data.is_none() && connection.attachment.is_none() {
                    connection.attachment =
                        Some(Attachment::NudgeAt(Instant::now() + ATTACH_NUDGE));
                }
                connection.clients.insert(peer.id, peer.clone());
                control(
                    session.server.as_ref(),
                    json!({"type":"connected","connectionId":id}),
                );
            }
        }
        true
    }

    fn heal_control(&self, route: &Route, id: u64, now: Instant) {
        let mut pages = self.pages.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = pages.get_mut(route.session()) else {
            return;
        };
        let Some(peer) = session.server.as_ref().filter(|peer| peer.id == id) else {
            return;
        };
        let mut sync = false;
        for connection in session.connections.values_mut() {
            match connection.attachment {
                Some(Attachment::ResetAt(deadline)) if now >= deadline => {
                    peer.close(1011, "Control unresponsive");
                    return;
                }
                Some(Attachment::NudgeAt(deadline)) if now >= deadline => {
                    connection.attachment = Some(Attachment::ResetAt(now + ATTACH_GRACE));
                    sync = true;
                }
                _ => (),
            }
        }
        if sync {
            sync_control(session);
        }
    }

    fn expire_pending(&self, route: &Route) {
        let Route::Client(session, id) = route else {
            return;
        };
        let mut pages = self.pages.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(connection) = pages
            .get_mut(session)
            .and_then(|s| s.connections.get_mut(id))
        {
            connection.expire_pending(Instant::now());
        }
    }

    fn deliver(&self, route: &Route, source: &Peer, message: Message) -> Option<Instant> {
        let len = match &message {
            Message::Text(str) => str.len(),
            Message::Binary(bytes) => bytes.len(),
            _ => return None,
        };
        if len > MAX_FRAME {
            source.close(1009, "Relay frame too large");
            return None;
        }
        if matches!(route, Route::Control(_)) {
            if len > 4096 {
                source.close(1009, "Relay control frame too large");
                return None;
            }
            if let Message::Text(text) = message
                && serde_json::from_str::<serde_json::Value>(&text)
                    .ok()
                    .and_then(|v| v["type"].as_str().map(str::to_owned))
                    .as_deref()
                    == Some("ping")
            {
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64;
                control(Some(source), json!({"type":"pong","ts":ts}));
            }
            return None;
        }
        let Ok(memory) = self
            .bytes
            .clone()
            .try_acquire_many_owned(len.saturating_add(FRAME_OVERHEAD) as u32)
        else {
            source.close(1013, "Relay ingress capacity");
            return None;
        };
        let frame = Arc::new(Frame {
            message,
            _memory: Some(memory),
        });
        let mut pages = self.pages.lock().unwrap_or_else(|e| e.into_inner());
        let session = pages.get_mut(route.session())?;
        match route {
            Route::Legacy(_, server) => {
                let (current, target) = if *server {
                    (&session.server, &session.client)
                } else {
                    (&session.client, &session.server)
                };
                if current.as_ref().is_some_and(|p| p.id == source.id)
                    && let Some(target) = target
                {
                    target.push(frame);
                }
            }
            Route::Control(_) => {}
            Route::Data(_, id) => {
                if let Some(connection) = session.connections.get(id)
                    && connection.data.as_ref().is_some_and(|p| p.id == source.id)
                {
                    for peer in connection.clients.values() {
                        peer.push(frame.clone());
                    }
                }
            }
            Route::Client(_, id) => {
                let connection = session.connections.get_mut(id)?;
                if !connection.clients.contains_key(&source.id) {
                    return None;
                }
                if let Some(target) = &connection.data {
                    target.push(frame);
                } else if connection.pending.len() >= self.limits.pending_frames
                    || connection.pending_bytes + len > self.limits.pending_bytes
                {
                    source.close(1013, "Relay attachment capacity");
                } else {
                    let deadline = self
                        .limits
                        .attach_timeout
                        .map(|duration| Instant::now() + duration);
                    connection.pending_bytes += len;
                    connection.pending.push_back(Pending {
                        source: source.id,
                        len,
                        deadline,
                        frame,
                    });
                    return deadline;
                }
            }
        }
        None
    }

    fn leave(&self, route: &Route, peer: u64) {
        let mut pages = self.pages.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = pages.get_mut(route.session()) else {
            return;
        };
        match route {
            Route::Legacy(_, server) => {
                clear(
                    if *server {
                        &mut session.server
                    } else {
                        &mut session.client
                    },
                    peer,
                );
            }
            Route::Control(_) => {
                clear(&mut session.server, peer);
            }
            Route::Data(_, id) => {
                if let Some(connection) = session.connections.get_mut(id)
                    && clear(&mut connection.data, peer)
                {
                    for peer in connection.clients.values() {
                        peer.finish(1012, "Server disconnected", true);
                    }
                    connection.clients.clear();
                    session.connections.remove(id);
                    control(
                        session.server.as_ref(),
                        json!({"type":"disconnected","connectionId":id}),
                    );
                }
            }
            Route::Client(_, id) => {
                if let Some(connection) = session.connections.get_mut(id)
                    && connection.clients.remove(&peer).is_some()
                {
                    connection.discard_pending(peer);
                    if !connection.clients.is_empty() {
                        return;
                    }
                    if let Some(data) = &connection.data {
                        data.close(1001, "Client disconnected");
                    }
                    session.connections.remove(id);
                    control(
                        session.server.as_ref(),
                        json!({"type":"disconnected","connectionId":id}),
                    );
                }
            }
        }
        if session.server.is_none() && session.client.is_none() && session.connections.is_empty() {
            pages.remove(route.session());
        }
    }
}
