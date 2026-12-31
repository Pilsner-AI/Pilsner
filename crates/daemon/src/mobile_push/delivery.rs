//! Opt-in notification handoff. Keep ingress independent of slow senders.
use super::{Authority, LocalRegistration, load_local_registrations};
use crate::{
    Host,
    access::{Origin, Principal},
    wire::workflow_attention,
};
use anyhow::{Result, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use pilsner_storage::{
    MobilePushClaim, MobilePushDisposition as Outcome, MobilePushEvent,
    MobilePushFailure as Failure, MobilePushTransport as Transport,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    sync::broadcast::error::RecvError,
    task::JoinHandle,
    time::timeout,
};
use zeroize::Zeroizing;

const SOCKET: &str = "mobile-push.sock";
const RECEIPT_SOCKET: &str = "mobile-push-v2.sock";
const RECEIPT_LIMIT: Duration = Duration::from_secs(10);
const MAX_RECEIPT: u64 = 1024;
const IO_LIMIT: Duration = Duration::from_secs(1);
const MIN_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy)]
enum Kind {
    AgentPermission,
    AgentError,
    AgentFinished,
    TerminalNeedsInput,
    TerminalFinished,
    SwarmApproval,
    SwarmEvidence,
    ExperimentReview,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::AgentPermission => "agent_permission",
            Self::AgentError => "agent_error",
            Self::AgentFinished => "agent_finished",
            Self::TerminalNeedsInput => "terminal_needs_input",
            Self::TerminalFinished => "terminal_finished",
            Self::SwarmApproval => "swarm_approval",
            Self::SwarmEvidence => "swarm_evidence",
            Self::ExperimentReview => "experiment_review",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "agent_permission" => Self::AgentPermission,
            "agent_error" => Self::AgentError,
            "agent_finished" => Self::AgentFinished,
            "terminal_needs_input" => Self::TerminalNeedsInput,
            "terminal_finished" => Self::TerminalFinished,
            "swarm_approval" => Self::SwarmApproval,
            "swarm_evidence" => Self::SwarmEvidence,
            "experiment_review" => Self::ExperimentReview,
            _ => return None,
        })
    }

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

    fn workflow(self) -> bool {
        matches!(
            self,
            Self::SwarmApproval | Self::SwarmEvidence | Self::ExperimentReview
        )
    }

    fn allowed(self, registration: &LocalRegistration) -> bool {
        let Some(prefs) = registration.preferences() else {
            // Pinned app versions without preference support have a separate filter.
            return !self.workflow() && !matches!(self, Self::AgentError);
        };
        let key = match self {
            Self::AgentPermission => "agentPermission",
            Self::AgentError => "agentError",
            Self::AgentFinished => "agentFinished",
            Self::TerminalNeedsInput => "terminalNeedsInput",
            Self::TerminalFinished => "terminalFinished",
            Self::SwarmApproval | Self::SwarmEvidence | Self::ExperimentReview => "workflowReview",
        };
        prefs["enabled"] == true && prefs["events"][key] == true
    }
}

#[derive(Serialize)]
struct Handoff<'a> {
    version: u8,
    #[serde(rename = "deliveryId", skip_serializing_if = "Option::is_none")]
    delivery_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attempt: Option<i64>,
    tokens: Vec<&'a str>,
    title: &'static str,
    body: &'static str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    version: u8,
    delivery_id: String,
    attempt: i64,
    outcome: ReceiptOutcome,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReceiptOutcome {
    Accepted,
    InvalidDevice,
    InvalidCredentials,
    RateLimited,
    ProviderUnavailable,
    ProviderRejected,
}

async fn receive_receipt(stream: UnixStream, delivery_id: &str, attempt: i64) -> Result<Outcome> {
    let mut bytes = Zeroizing::new(Vec::new());
    let n = timeout(
        RECEIPT_LIMIT,
        stream.take(MAX_RECEIPT + 1).read_to_end(&mut bytes),
    )
    .await??;
    ensure!(
        n > 1
            && n <= MAX_RECEIPT as usize
            && bytes.last() == Some(&b'\n')
            && !bytes[..n - 1].contains(&b'\n'),
        "invalid mobile push receipt framing"
    );
    let receipt: Receipt = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("invalid mobile push receipt"))?;
    ensure!(
        receipt.version == 2 && receipt.delivery_id == delivery_id && receipt.attempt == attempt,
        "mobile push receipt does not match delivery"
    );
    Ok(match receipt.outcome {
        ReceiptOutcome::Accepted => Outcome::Accepted,
        ReceiptOutcome::InvalidDevice => Outcome::Failed(Failure::InvalidDevice),
        ReceiptOutcome::InvalidCredentials => Outcome::Failed(Failure::InvalidCredentials),
        ReceiptOutcome::RateLimited => Outcome::Retry(Failure::RateLimited),
        ReceiptOutcome::ProviderUnavailable => Outcome::Retry(Failure::ProviderUnavailable),
        ReceiptOutcome::ProviderRejected => Outcome::Failed(Failure::Rejected),
    })
}

fn authorized(host: &Host, origin: Origin, kind: Kind, scope: &Value) -> bool {
    let permit = |action, input| host.policy.authorize(origin, None, action, input).is_ok();
    host.policy.bind(origin).is_ok_and(|bound| bound == origin)
        && permit("connect", &Value::Null)
        && permit("workspace.read", scope)
        && permit("workspace.get", scope)
        && permit(
            if kind.terminal() {
                "terminal.list"
            } else {
                "fetch_agent_request"
            },
            scope,
        )
        && (!matches!(kind, Kind::AgentPermission) || permit("permission.list", scope))
}

async fn current_scope(host: &Host, kind: Kind, item: &MobilePushClaim) -> Option<Value> {
    let workspace = item.event.workspace_id.clone();
    let resource = item.event.resource_id.clone();
    let terminal = kind.terminal();
    if terminal {
        let info = host.terminal_activity.current(&resource).await?;
        if host.terminals.bound_workspace(&info).as_deref() != Some(&workspace) {
            return None;
        }
    }
    let workspace = host
        .db
        .call(move |db| {
            let workspace = db.workspace(&workspace)?;
            ensure!(!workspace.archived, "workspace unavailable");
            if !terminal {
                let agent = db.agent(&resource)?;
                ensure!(
                    !agent.archived && agent.workspace_id == workspace.id,
                    "agent unavailable"
                );
            }
            Ok(workspace)
        })
        .await
        .ok()?;
    let mut scope = json!({"id":workspace.id,"workspaceId":workspace.id,
        "projectId":workspace.project_id,"cwd":workspace.cwd});
    scope[if kind.terminal() {
        "terminalId"
    } else {
        "agentId"
    }] = json!(item.event.resource_id);
    Some(scope)
}

async fn password_generation(host: &Host) -> Option<uuid::Uuid> {
    let settings = host.config.read().await;
    if settings.effective_verifier().is_some() {
        return Some(host.password_sessions.active_push_generation());
    }
    // A password file can change without a reload or a new login.
    let revision = settings
        .password()
        .ok()
        .flatten()
        .as_deref()
        .map(|password| crate::password::revision(password));
    let active = host
        .password_sessions
        .observe_push_file_revision(revision.clone());
    revision.and(active)
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub(crate) fn start(host: Arc<Host>) -> JoinHandle<()> {
    let events = host.events.subscribe();
    let mut stop = host.stop.subscribe();
    tokio::spawn(async move {
        tokio::select! {
            _ = stop.wait_for(|stopped| *stopped) => {},
            _ = collect(host.clone(), events) => {},
            _ = deliver(host) => {},
        }
    })
}

async fn collect(host: Arc<Host>, mut events: tokio::sync::broadcast::Receiver<Value>) {
    loop {
        let event = match events.recv().await {
            Ok(event) => event,
            Err(RecvError::Closed) => break,
            Err(RecvError::Lagged(count)) => {
                tracing::warn!(count, "Mobile push event stream lagged");
                continue;
            }
        };
        let Some((kind, scope)) = Kind::from_event(&event) else {
            continue;
        };
        let settings = host.config.read().await;
        if !settings.mobile_push_delivery
            || settings.mobile_push_transport == Transport::Expo
            || !event["recipient"].is_null()
            || host.presence.has_recent_subscriber(kind.terminal())
            || scope["workspaceId"].as_str().is_none_or(str::is_empty)
        {
            continue;
        }
        let resource = if kind.terminal() {
            "terminalId"
        } else {
            "agentId"
        };
        let entry = MobilePushEvent {
            kind: kind.name().to_owned(),
            workspace_id: scope["workspaceId"].as_str().unwrap_or_default().to_owned(),
            resource_id: scope[resource].as_str().unwrap_or_default().to_owned(),
            transport: settings.mobile_push_transport,
        };
        if host
            .db
            .call(move |db| db.enqueue_mobile_push(&entry, now()))
            .await
            .is_err()
        {
            tracing::warn!("Mobile push event could not be queued");
        }
    }
}

async fn deliver(host: Arc<Host>) {
    let mut ticks = tokio::time::interval(MIN_INTERVAL);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut inflight = FuturesUnordered::new();
    loop {
        tokio::select! {
            _ = ticks.tick() => {
                // A slow provider receipt must not block the other devices.
                let limit = if host.config.read().await.mobile_push_transport == Transport::SocketReceipts {
                    8
                } else { 1 };
                while inflight.len() < limit {
                    match host.db.call(|db| db.claim_mobile_push(now())).await {
                        Ok(Some(item)) => inflight.push(dispatch_pending(&host, item)),
                        Ok(None) => break,
                        Err(_) => {
                            tracing::warn!("Mobile push queue claim failed");
                            break;
                        }
                    }
                }
            }
            Some(result) = inflight.next(), if !inflight.is_empty() => {
                if result.is_err() {
                    tracing::warn!("Mobile push queue update failed");
                }
            }
        }
    }
}

async fn dispatch_pending(host: &Host, item: MobilePushClaim) -> Result<()> {
    let outcome = match Kind::from_name(&item.event.kind) {
        Some(kind) => dispatch(host, kind, &item)
            .await
            .unwrap_or(Outcome::Retry(Failure::AdapterUnavailable)),
        None => Outcome::Suppressed,
    };
    host.db
        .call(move |db| db.finish_mobile_push(&item, now(), outcome))
        .await?;
    Ok(())
}

async fn eligible(host: &Host, kind: Kind, item: &MobilePushClaim) -> bool {
    let settings = host.config.read().await;
    settings.mobile_push_delivery
        && item.event.transport != Transport::Expo
        && settings.mobile_push_transport == item.event.transport
        && !item.targets.is_empty()
        // An agent or terminal subscription does not subscribe to workflow reviews.
        && (kind.workflow() || !host.presence.has_recent_subscriber(kind.terminal()))
}

async fn registrations(home: &Path) -> Result<Vec<LocalRegistration>> {
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || load_local_registrations(&home)).await?
}

async fn connect(home: &Path, receipts: bool) -> Result<UnixStream> {
    let directory = home.join("identity");
    ensure!(
        pilsner_hub_connector::private::directory(&directory, false)?.is_some(),
        "private mobile push socket unavailable"
    );
    let path = directory.join(if receipts { RECEIPT_SOCKET } else { SOCKET });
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

async fn authorized_tokens(
    host: &Host,
    kind: Kind,
    item: &MobilePushClaim,
    records: &[LocalRegistration],
) -> Vec<usize> {
    let target = |row: &LocalRegistration| {
        let token = row.token();
        (token.starts_with("apns:") || token.starts_with("fcm:"))
            && kind.allowed(row)
            && item.targets.binary_search(&row.target).is_ok()
    };
    if kind.workflow() {
        let actor = Principal {
            origin: Origin::Local,
            session: None,
        };
        let event = item.event.clone();
        let Ok(Some((review, workspace))) = host
            .db
            .call(move |db| {
                let row = db.workflow_review_for_push(&chrono::Utc::now().to_rfc3339(), &event)?;
                row.map(|r| db.workspace(&r.workspace_id).map(|ws| (r, ws)))
                    .transpose()
            })
            .await
        else {
            return Vec::new();
        };
        let scope = json!({"id":workspace.id, "workspaceId":workspace.id,
            "projectId":workspace.project_id,"cwd":workspace.cwd});
        let permit = |action, input| actor.check(host.policy.as_ref(), action, input).is_ok();
        if !host
            .policy
            .bind(Origin::Local)
            .is_ok_and(|bound| bound == Origin::Local)
            || !workflow_attention::available(host, &actor, host.listen.ip().is_loopback())
            || !permit("connect", &Value::Null)
            || !permit("workspace.read", &scope)
            || !permit("workspace.get", &scope)
            || !permit(
                if matches!(kind, Kind::ExperimentReview) {
                    "workspace.experiment.inspect.request"
                } else {
                    "workspace.swarm.inspect.request"
                },
                &Value::Null,
            )
            || !workflow_attention::visible(host, &actor, &review)
        {
            return Vec::new();
        }
        return records
            .iter()
            .enumerate()
            .filter(|(_, row)| matches!(row.authority, Authority::Owner) && target(row))
            .map(|(index, _)| index)
            .collect();
    }
    let Some(scope) = current_scope(host, kind, item).await else {
        return Vec::new();
    };
    let ingress = host.tailscale.active_push_generation().await;
    let generation = password_generation(host).await;
    records
        .iter()
        .enumerate()
        .filter(|(_, row)| target(row))
        .filter(|(_, row)| match row.authority {
            Authority::Owner => authorized(host, Origin::Local, kind, &scope),
            Authority::Password {
                generation: registered,
                ingress: route,
            } => {
                generation == Some(registered)
                    && (route.is_none() || route == ingress)
                    && authorized(host, Origin::Password, kind, &scope)
            }
        })
        .map(|(index, _)| index)
        .collect()
}

async fn dispatch(host: &Host, kind: Kind, item: &MobilePushClaim) -> Result<Outcome> {
    if !eligible(host, kind, item).await {
        return Ok(Outcome::Suppressed);
    }
    let home = &host.home;
    let records = registrations(home).await?;
    if authorized_tokens(host, kind, item, &records)
        .await
        .is_empty()
    {
        return Ok(Outcome::Suppressed);
    }
    let receipts = item.event.transport == Transport::SocketReceipts;
    let mut stream = connect(home, receipts).await?;
    // Re-read registrations and current authority after connecting.
    let records = registrations(home).await?;
    if !eligible(host, kind, item).await {
        return Ok(Outcome::Suppressed);
    }
    let indices = authorized_tokens(host, kind, item, &records).await;
    let tokens: Vec<_> = indices
        .into_iter()
        .map(|index| records[index].token())
        .collect();
    if tokens.is_empty() {
        return Ok(Outcome::Suppressed);
    }
    ensure!(
        !receipts || tokens.len() == 1,
        "invalid receipt target count"
    );
    let mut line = Zeroizing::new(Vec::new());
    serde_json::to_writer(
        &mut *line,
        &Handoff {
            version: if receipts { 2 } else { 1 },
            delivery_id: receipts.then_some(item.delivery_id()),
            attempt: receipts.then_some(item.attempts),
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
    if receipts {
        return Ok(receive_receipt(stream, item.delivery_id(), item.attempts)
            .await
            .unwrap_or(Outcome::Retry(Failure::MissingReceipt)));
    }
    Ok(Outcome::HandedOff)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn parse(frame: &[u8]) -> Result<Outcome> {
        let (mut adapter, reader) = UnixStream::pair()?;
        adapter.write_all(frame).await?;
        adapter.shutdown().await?;
        receive_receipt(reader, "push_a", 2).await
    }

    #[tokio::test]
    async fn receipts_are_bounded_and_match_the_current_delivery_and_attempt() -> Result<()> {
        let reply = |status: &str| {
            format!(
                "{}\n",
                json!({"version":2,"deliveryId":"push_a","attempt":2,"outcome":status})
            )
        };
        let ok = reply("accepted");
        assert!(matches!(parse(ok.as_bytes()).await?, Outcome::Accepted));
        for invalid in [
            String::new(),
            ok.trim_end().to_owned(),
            ok.repeat(2),
            ok.replace("push_a", "push_b"),
            ok.replace("\"attempt\":2", "\"attempt\":1"),
            ok.replace("\"version\":2", "\"version\":1"),
            ok.replace('}', ",\"details\":\"untrusted\"}"),
            reply("unknown"),
            " ".repeat(MAX_RECEIPT as usize) + &ok,
        ] {
            assert!(parse(invalid.as_bytes()).await.is_err());
        }
        assert!(matches!(
            parse(reply("invalid_device").as_bytes()).await?,
            Outcome::Failed(Failure::InvalidDevice)
        ));
        assert!(matches!(
            parse(reply("rate_limited").as_bytes()).await?,
            Outcome::Retry(Failure::RateLimited)
        ));
        assert!(matches!(
            parse(reply("provider_unavailable").as_bytes()).await?,
            Outcome::Retry(Failure::ProviderUnavailable)
        ));
        Ok(())
    }
}
