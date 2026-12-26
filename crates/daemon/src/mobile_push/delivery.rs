//! Best effort handoff to an operator-owned Unix socket. No network transport.
use super::{LocalRegistration, load_local_registrations};
use crate::{Host, access::Origin};
use anyhow::{Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    net::UnixStream,
    sync::broadcast::error::RecvError,
    task::JoinHandle,
    time::{Instant, timeout},
};
use zeroize::Zeroizing;

const SOCKET: &str = "mobile-push.sock";
const IO_LIMIT: Duration = Duration::from_secs(1);
const MIN_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy)]
enum Kind {
    AgentPermission,
    AgentError,
    AgentFinished,
    TerminalNeedsInput,
    TerminalFinished,
}

impl Kind {
    fn from_event(event: &Value) -> Option<(Self, Value)> {
        let workspace = &event["workspaceId"];
        let reason = event["reason"].as_str()?;
        if let Some(agent) = event["attentionRaised"].as_str() {
            let kind = match reason {
                "permission" => Self::AgentPermission,
                "error" => Self::AgentError,
                "finished" => Self::AgentFinished,
                _ => return None,
            };
            Some((kind, json!({"workspaceId":workspace,"agentId":agent})))
        } else {
            let terminal = event["terminalAttention"].as_str()?;
            let kind = match reason {
                "needs_input" => Self::TerminalNeedsInput,
                "finished" => Self::TerminalFinished,
                _ => return None,
            };
            Some((kind, json!({"workspaceId":workspace,"terminalId":terminal})))
        }
    }

    fn terminal(self) -> bool {
        matches!(self, Self::TerminalNeedsInput | Self::TerminalFinished)
    }

    fn allowed(self, registration: &LocalRegistration) -> bool {
        let Some(prefs) = registration.preferences() else {
            // Pinned app versions without preference support have a separate filter.
            return !matches!(self, Self::AgentError);
        };
        let key = match self {
            Self::AgentPermission => "agentPermission",
            Self::AgentError => "agentError",
            Self::AgentFinished => "agentFinished",
            Self::TerminalNeedsInput => "terminalNeedsInput",
            Self::TerminalFinished => "terminalFinished",
        };
        prefs["enabled"] == true && prefs["events"][key] == true
    }
}

#[derive(Serialize)]
struct Handoff<'a> {
    version: u8,
    tokens: Vec<&'a str>,
    title: &'static str,
    body: &'static str,
}

pub(crate) fn start(host: Arc<Host>) -> JoinHandle<()> {
    let mut events = host.events.subscribe();
    let mut stop = host.stop.subscribe();
    tokio::spawn(async move {
        let mut next = Instant::now();
        loop {
            tokio::select! {
                biased;
                _ = async { let _ = stop.wait_for(|stopped| *stopped).await; } => break,
                event = events.recv() => {
                    let event = match event {
                        Ok(event) => event,
                        Err(RecvError::Closed) => break,
                        Err(RecvError::Lagged(_)) => {
                            events = events.resubscribe();
                            continue;
                        }
                    };
                    if Instant::now() < next {
                        continue;
                    }
                    let Some((kind, scope)) = Kind::from_event(&event) else {
                        continue;
                    };
                    let settings = host.config.read().await;
                    if !settings.mobile_push_delivery
                        || !event["recipient"].is_null()
                        || host.presence.has_recent_subscriber(kind.terminal())
                    {
                        continue;
                    }
                    // These registrations predate resource grants. Only hand off
                    // host-wide Community-style events, never managed scopes.
                    if ![Origin::Local, Origin::Password].into_iter().all(|origin| {
                        host.policy.bind(origin).is_ok_and(|bound| bound == origin)
                            && host.policy.authorize(origin, None, "workspace.read", &scope).is_ok()
                    }) {
                        continue;
                    }
                    next = Instant::now() + MIN_INTERVAL;
                    tokio::select! {
                        biased;
                        _ = async { let _ = stop.wait_for(|stopped| *stopped).await; } => break,
                        _ = dispatch(&host.home, kind) => {}
                    }
                    // Drop a burst that arrived while the receiver was busy.
                    events = events.resubscribe();
                }
            }
        }
    })
}

async fn registrations(home: &Path) -> Result<Vec<LocalRegistration>> {
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || load_local_registrations(&home)).await?
}

async fn connect(home: &Path) -> Result<UnixStream> {
    let directory = home.join("identity");
    ensure!(
        pilsner_hub_connector::private::directory(&directory, false)?.is_some(),
        "private mobile push socket unavailable"
    );
    let path = directory.join(SOCKET);
    let ownership = directory.symlink_metadata()?;
    let socket = path.symlink_metadata()?;
    ensure!(
        socket.file_type().is_socket()
            && socket.uid() == ownership.uid()
            && socket.mode() & 0o077 == 0,
        "private mobile push socket unavailable"
    );
    let stream = timeout(IO_LIMIT, UnixStream::connect(&path)).await??;
    ensure!(
        stream.peer_cred()?.uid() == ownership.uid(),
        "private mobile push socket unavailable"
    );
    Ok(stream)
}

async fn dispatch(home: &Path, kind: Kind) -> Result<()> {
    if !registrations(home)
        .await?
        .iter()
        .any(|row| kind.allowed(row))
    {
        return Ok(());
    }
    let mut stream = connect(home).await?;
    // Read again after connecting, so a blocked or unavailable adapter cannot
    // make a now-revoked or expired registration eligible at handoff.
    let records = registrations(home).await?;
    let tokens: Vec<_> = records
        .iter()
        .filter(|row| kind.allowed(row))
        .map(LocalRegistration::token)
        .collect();
    if tokens.is_empty() {
        return Ok(());
    }
    let mut line = Zeroizing::new(Vec::new());
    serde_json::to_writer(
        &mut *line,
        &Handoff {
            version: 1,
            tokens,
            title: "Pilsner",
            body: "Open Pilsner to view activity.",
        },
    )?;
    line.push(b'\n');
    timeout(IO_LIMIT, async {
        stream.write_all(&line).await?;
        stream.shutdown().await
    })
    .await??;
    Ok(())
}
