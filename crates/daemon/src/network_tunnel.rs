//! The private desktop tunnel is opt-in, local-only and destination allowlisted.
use crate::{Host, access::Origin, wire::socket::WebSocket};
use axum::extract::ws::Message;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::{Semaphore, mpsc, watch},
    task::AbortHandle,
    time::timeout,
};
use uuid::Uuid;

pub(crate) const REQUEST: &str = "network.tunnel.create_ticket.request";
const TICKET_LIFE: Duration = Duration::from_secs(10);
const MAX_TICKETS: usize = 32;
const MAX_STREAMS: usize = 16;
const MAX_DATA: usize = 8192;
const STREAM_WINDOW: usize = 32768;
const CONNECTION_WINDOW: usize = STREAM_WINDOW * 8;
const IO_TIMEOUT: Duration = Duration::from_secs(5);

struct Grant {
    origin: Origin,
    lease: watch::Receiver<()>,
    expires: Instant,
}

pub(crate) struct Service {
    targets: HashSet<SocketAddr>,
    tickets: Mutex<HashMap<[u8; 32], Grant>>,
    sockets: Semaphore,
}

impl Service {
    fn new(value: &str) -> Self {
        let mut targets = HashSet::new();
        for part in value.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            match part.parse::<SocketAddr>() {
                Ok(addr) if addr.ip().is_loopback() && addr.port() > 0 && targets.len() < 32 => {
                    targets.insert(addr);
                }
                _ => {
                    targets.clear();
                    break;
                }
            }
        }
        Self {
            targets,
            tickets: Mutex::default(),
            sockets: Semaphore::new(8),
        }
    }

    pub(crate) fn from_env() -> Self {
        Self::new(&std::env::var("PILSNER_BROWSER_TUNNEL_TARGETS").unwrap_or_default())
    }

    pub(crate) fn available(&self) -> bool {
        !self.targets.is_empty()
    }

    pub(crate) fn issue(
        &self,
        origin: Origin,
        lease: watch::Receiver<()>,
        now: Instant,
    ) -> Option<(String, i64)> {
        if !self.available()
            || !matches!(origin, Origin::Local | Origin::ManagedLocal)
            || lease.has_changed().is_err()
        {
            return None;
        }
        let mut tickets = self.tickets.lock().ok()?;
        tickets.retain(|_, grant| grant.expires > now && grant.lease.has_changed().is_ok());
        if tickets.len() >= MAX_TICKETS {
            return None;
        }
        let ticket = format!(
            "pnt1_{}{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        );
        tickets.insert(
            Sha256::digest(ticket.as_bytes()).into(),
            Grant {
                origin,
                lease,
                expires: now + TICKET_LIFE,
            },
        );
        Some((
            ticket,
            chrono::Utc::now().timestamp_millis() + TICKET_LIFE.as_millis() as i64,
        ))
    }

    fn redeem(&self, ticket: &str, now: Instant) -> Option<Grant> {
        if ticket.len() != 69 || !ticket.starts_with("pnt1_") {
            return None;
        }
        let key: [u8; 32] = Sha256::digest(ticket.as_bytes()).into();
        let grant = self.tickets.lock().ok()?.remove(&key)?;
        (grant.expires > now && grant.lease.has_changed().is_ok()).then_some(grant)
    }

    fn destination(&self, host: &str, port: u16) -> Option<SocketAddr> {
        let candidates = if host.eq_ignore_ascii_case("localhost") {
            [
                Some(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
                Some(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)),
            ]
        } else {
            [host.parse().ok(), None]
        };
        candidates
            .into_iter()
            .flatten()
            .map(|ip| SocketAddr::new(ip, port))
            .find(|addr| self.targets.contains(addr))
    }
}

type SocketResult<T> = anyhow::Result<T>;

pub(crate) async fn accept(ws: &mut WebSocket, host: &Host, hello: Value) {
    let grant = hello["ticket"]
        .as_str()
        .and_then(|ticket| host.network_tunnel.redeem(ticket, Instant::now()));
    let Some(grant) = grant.filter(|grant| allowed(host, grant.origin)) else {
        let _ = wire(ws, Message::Text(json!({
            "type":"tunnel_error","code":"invalid_ticket","message":"Tunnel ticket unavailable",
        }).to_string().into())).await;
        return;
    };
    let Ok(_slot) = host.network_tunnel.sockets.try_acquire() else {
        let _ = wire(
            ws,
            Message::Text(
                json!({
                    "type":"tunnel_error","code":"busy","message":"Tunnel limit reached",
                })
                .to_string()
                .into(),
            ),
        )
        .await;
        return;
    };
    let _ = session(ws, host, grant).await;
}

pub(crate) fn allowed(host: &Host, origin: Origin) -> bool {
    matches!(origin, Origin::Local | Origin::ManagedLocal)
        && host
            .policy
            .authorize(origin, None, REQUEST, &Value::Null)
            .is_ok()
}

async fn wire(ws: &mut WebSocket, frame: Message) -> SocketResult<()> {
    timeout(IO_TIMEOUT, ws.send(frame)).await?
}

async fn send(ws: &mut WebSocket, kind: u8, id: u32, payload: &[u8]) -> SocketResult<()> {
    let mut frame = Vec::with_capacity(16 + payload.len());
    frame.extend_from_slice(&[1, kind, 0, 0]);
    frame.extend_from_slice(&id.to_be_bytes());
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&[0; 4]);
    frame.extend_from_slice(payload);
    wire(ws, Message::Binary(frame.into())).await
}

fn frame(bytes: &[u8]) -> Option<(u8, u32, &[u8])> {
    let head = bytes.get(..16)?;
    let kind = head[1];
    let id = u32::from_be_bytes(head[4..8].try_into().ok()?);
    let size = u32::from_be_bytes(head[8..12].try_into().ok()?) as usize;
    if head[0] != 1
        || head[2..4] != [0, 0]
        || head[12..16] != [0; 4]
        || size != bytes.len() - 16
        || size > MAX_DATA
        || (id == 0 && !matches!(kind, 4 | 7 | 8))
        || (id != 0 && matches!(kind, 7 | 8))
    {
        return None;
    }
    Some((kind, id, &bytes[16..]))
}

enum Write {
    Data(Vec<u8>),
    End,
}
enum Event {
    Ready,
    Read(Vec<u8>),
    Written(usize),
    End,
}

struct Stream {
    task: AbortHandle,
    write: mpsc::Sender<Write>,
    read: mpsc::Sender<usize>,
    ready: bool,
    read_eof: bool,
    write_eof: bool,
    send_credit: usize,
    queued: usize,
    reserved: usize,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn open_stream(id: u32, addr: SocketAddr, events: mpsc::Sender<(u32, Event)>) -> Stream {
    let (write, mut input) = mpsc::channel::<Write>(16);
    let (read, mut demand) = mpsc::channel::<usize>(1);
    let task = tokio::spawn(async move {
        let run = async {
            let tcp = timeout(IO_TIMEOUT, TcpStream::connect(addr)).await??;
            events.send((id, Event::Ready)).await?;
            let (mut reader, mut writer) = tcp.into_split();
            let output = async {
                while let Some(count) = demand.recv().await {
                    let mut bytes = vec![0; count];
                    let size = reader.read(&mut bytes).await?;
                    bytes.truncate(size);
                    events.send((id, Event::Read(bytes))).await?;
                    if size == 0 {
                        break;
                    }
                }
                SocketResult::Ok(())
            };
            let inbound = async {
                while let Some(chunk) = input.recv().await {
                    match chunk {
                        Write::Data(bytes) => {
                            timeout(IO_TIMEOUT, writer.write_all(&bytes)).await??;
                            events.send((id, Event::Written(bytes.len()))).await?;
                        }
                        Write::End => {
                            writer.shutdown().await?;
                            break;
                        }
                    }
                }
                SocketResult::Ok(())
            };
            tokio::try_join!(output, inbound)?;
            SocketResult::Ok(())
        };
        let _ = run.await;
        let _ = events.send((id, Event::End)).await;
    })
    .abort_handle();
    Stream {
        task,
        write,
        read,
        ready: false,
        read_eof: false,
        write_eof: false,
        send_credit: STREAM_WINDOW,
        queued: 0,
        reserved: 0,
    }
}

async fn drop_stream(
    ws: &mut WebSocket,
    streams: &mut HashMap<u32, Stream>,
    id: u32,
    reason: u16,
    outbound: &mut usize,
    inbound: &mut usize,
) -> SocketResult<()> {
    if let Some(stream) = streams.remove(&id) {
        *outbound += stream.reserved;
        *inbound += stream.queued;
        if stream.queued != 0 {
            send(ws, 4, 0, &(stream.queued as u32).to_be_bytes()).await?;
        }
    }
    send(ws, 6, id, &reason.to_be_bytes()).await
}

async fn session(ws: &mut WebSocket, host: &Host, mut grant: Grant) -> SocketResult<()> {
    wire(ws, Message::Text(json!({
        "type":"tunnel_ready","maxFramePayloadBytes":MAX_DATA,
        "initialStreamWindowBytes":STREAM_WINDOW,"initialConnectionWindowBytes":CONNECTION_WINDOW,
    }).to_string().into())).await?;
    let (events, mut input) = mpsc::channel(32);
    let (mut outbound, mut inbound) = (CONNECTION_WINDOW, CONNECTION_WINDOW);
    let mut streams = HashMap::<u32, Stream>::new();
    let mut last_id = 0;
    let mut stop = host.stop.subscribe();
    let lifetime = tokio::time::sleep(Duration::from_secs(300));
    tokio::pin!(lifetime);
    let mut recheck = tokio::time::interval(Duration::from_secs(1));
    loop {
        for stream in streams.values_mut() {
            if !stream.ready || stream.read_eof || stream.reserved != 0 {
                continue;
            }
            let count = outbound.min(stream.send_credit).min(MAX_DATA);
            if count > 0 && stream.read.try_send(count).is_ok() {
                stream.reserved = count;
                outbound -= count;
                stream.send_credit -= count;
            }
        }
        tokio::select! {
            _ = &mut lifetime => break,
            _ = grant.lease.changed() => break,
            _ = stop.changed() => break,
            _ = recheck.tick() => {
                if !allowed(host, grant.origin) { break; }
            }
            message = ws.recv() => {
                let Some(Ok(message)) = message else { break; };
                let bytes = match message {
                    Message::Binary(bytes) => bytes,
                    Message::Ping(_) | Message::Pong(_) => continue,
                    _ => break,
                };
                let Some((kind,id,body)) = frame(&bytes) else { break; };
                if !allowed(host, grant.origin) || grant.lease.has_changed().is_err() { break; }
                match kind {
                    1 if id > last_id && body.len() >= 4 => {
                        last_id = id;
                        let port = u16::from_be_bytes([body[0],body[1]]);
                        let length = usize::from(u16::from_be_bytes([body[2],body[3]]));
                        if length != body.len() - 4 || !(1..=1024).contains(&length) { break; }
                        let Some(addr) = std::str::from_utf8(&body[4..]).ok()
                            .and_then(|name| host.network_tunnel.destination(name, port))
                            .filter(|addr| *addr != host.listen) else {
                            send(ws, 6, id, &5_u16.to_be_bytes()).await?;
                            continue;
                        };
                        if streams.len() >= MAX_STREAMS {
                            send(ws, 6, id, &7_u16.to_be_bytes()).await?;
                        } else {
                            streams.insert(id, open_stream(id, addr, events.clone()));
                        }
                    }
                    3 if !body.is_empty() => {
                        let Some(stream) = streams.get_mut(&id) else { continue; };
                        if !stream.ready || stream.write_eof || body.len() > inbound
                            || stream.queued + body.len() > STREAM_WINDOW
                            || stream.write.try_send(Write::Data(body.to_vec())).is_err() {
                            drop_stream(ws,&mut streams,id,8,&mut outbound,&mut inbound).await?;
                        } else {
                            inbound -= body.len();
                            stream.queued += body.len();
                        }
                    }
                    4 if body.len() == 4 => {
                        let credit = u32::from_be_bytes(body.try_into()?) as usize;
                        if credit == 0 { break; }
                        if id == 0 {
                            let reserved = streams.values().map(|stream| stream.reserved).sum::<usize>();
                            if credit > CONNECTION_WINDOW - outbound - reserved { break; }
                            outbound += credit;
                        } else if let Some(stream) = streams.get_mut(&id) {
                            if credit > STREAM_WINDOW - stream.send_credit - stream.reserved {
                                drop_stream(ws,&mut streams,id,8,&mut outbound,&mut inbound).await?;
                            } else { stream.send_credit += credit; }
                        }
                    }
                    5 if body.is_empty() => {
                        if let Some(stream) = streams.get_mut(&id) {
                            if !stream.write_eof && stream.write.try_send(Write::End).is_err() {
                                drop_stream(ws,&mut streams,id,10,&mut outbound,&mut inbound).await?;
                            } else { stream.write_eof = true; }
                        }
                    }
                    6 if (2..=1026).contains(&body.len())
                        && u16::from_be_bytes([body[0], body[1]]) <= 11
                        && std::str::from_utf8(&body[2..]).is_ok() => {
                        if streams.contains_key(&id) {
                            drop_stream(ws,&mut streams,id,0,&mut outbound,&mut inbound).await?;
                        }
                    }
                    7 if body.len() <= 64 => send(ws,8,0,body).await?,
                    8 if body.len() <= 64 => (),
                    _ => break,
                }
            }
            Some((id, event)) = input.recv() => {
                let Some(stream) = streams.get_mut(&id) else { continue; };
                match event {
                    Event::Ready => {
                        stream.ready = true;
                        send(ws,2,id,&(STREAM_WINDOW as u32).to_be_bytes()).await?;
                    }
                    Event::Read(bytes) => {
                        let unused = std::mem::take(&mut stream.reserved) - bytes.len();
                        outbound += unused;
                        stream.send_credit += unused;
                        if bytes.is_empty() {
                            stream.read_eof = true;
                            send(ws,5,id,&[]).await?;
                        } else { send(ws,3,id,&bytes).await?; }
                    }
                    Event::Written(count) => {
                        stream.queued -= count;
                        inbound += count;
                        send(ws,4,id,&(count as u32).to_be_bytes()).await?;
                        send(ws,4,0,&(count as u32).to_be_bytes()).await?;
                    }
                    Event::End => {
                        let reason = if !stream.ready { 2 } else if stream.read_eof { 0 } else { 10 };
                        drop_stream(ws,&mut streams,id,reason,&mut outbound,&mut inbound).await?;
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tickets_expire_are_consumed_once_and_follow_the_control_connection() {
        let service = Service::new("127.0.0.1:8080");
        let now = Instant::now();
        let (owner, lease) = watch::channel(());
        let (first, _) = service.issue(Origin::Local, lease.clone(), now).unwrap();
        assert!(service.redeem(&first, now).is_some());
        assert!(service.redeem(&first, now).is_none());
        let (expires, _) = service.issue(Origin::Local, lease.clone(), now).unwrap();
        assert!(service.redeem(&expires, now + TICKET_LIFE).is_none());
        let (revoked, _) = service.issue(Origin::Local, lease, now).unwrap();
        drop(owner);
        assert!(service.redeem(&revoked, now).is_none());
    }

    #[test]
    fn configured_targets_are_exact_numeric_loopback_addresses() {
        let service = Service::new("127.0.0.1:8080,[::1]:8081");
        assert_eq!(
            service.destination("localhost", 8081),
            Some("[::1]:8081".parse().unwrap())
        );
        assert_eq!(service.destination("127.0.0.1", 8081), None);
        assert!(!Service::new("127.0.0.1:80,192.0.2.1:80").available());
    }
}
