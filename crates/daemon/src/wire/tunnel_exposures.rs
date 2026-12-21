//! General exposure requests and subscriptions are bound to the authenticated socket.
use super::*;
use access::Principal;
use pilsner_tunnels::{Exposure, ExposureObserver, ExposureScope, TunnelError, TunnelStatus};
use std::{collections::BTreeMap, net::IpAddr};
use tokio::sync::broadcast::error::RecvError;

const LIST: &str = "tunnel.exposures.list.request";
const OPEN: &str = "tunnel.exposure.open.request";
const CLOSE: &str = "tunnel.exposure.close.request";
const CHANGE: &str = "tunnel.exposure.changed";

pub(super) fn handles(kind: &str) -> bool {
    matches!(kind, LIST | OPEN | CLOSE)
}

fn owner(h: &Host, principal: &Principal, local_owner: bool) -> Result<()> {
    ensure!(
        local_owner && matches!(principal.origin, Origin::Local | Origin::ManagedLocal),
        "local owner required"
    );
    principal.check(h.policy.as_ref(), "connect", &Value::Null)
}

pub(super) async fn available(h: &Host, principal: &Principal, local_owner: bool) -> bool {
    if owner(h, principal, local_owner).is_err()
        || principal
            .check(h.policy.as_ref(), LIST, &Value::Null)
            .is_err()
    {
        return false;
    }
    let cfg = h.config.read().await;
    for scope in cfg.tunnels.exposure_scopes() {
        if binding(h, principal, &cfg, &scope, LIST).await.is_ok() {
            return true;
        }
    }
    false
}

async fn binding(
    h: &Host,
    principal: &Principal,
    cfg: &config::Settings,
    scope: &ExposureScope,
    method: &str,
) -> Result<Value> {
    ensure!(
        cfg.trusted_workspaces.contains(&scope.workspace)
            && cfg.tunnels.exposure_scope(&scope.profile).as_ref() == Some(scope),
        "profile is unavailable"
    );
    let id = scope.workspace.clone();
    let w = h.db.call(move |db| db.workspace(&id)).await?;
    ensure!(!w.archived, "workspace is archived");
    let input = json!({"id":w.id, "workspaceId":w.id, "projectId":w.project_id, "cwd":w.cwd,
        "providerId":scope.profile, "host":scope.host.to_string(), "port":scope.port});
    check(h, principal, method, &input)?;
    Ok(input)
}

fn check(h: &Host, principal: &Principal, method: &str, binding: &Value) -> Result<()> {
    principal.check(h.policy.as_ref(), "connect", &Value::Null)?;
    principal.check(h.policy.as_ref(), "workspace.get", binding)?;
    principal.check(h.policy.as_ref(), method, binding)
}

fn row(exposure: &Exposure) -> Value {
    let mut target = json!({"host":exposure.scope.host.to_string(), "port":exposure.scope.port});
    if let Some(label) = &exposure.label {
        target["label"] = json!(label);
    }
    if let Some(slug) = &exposure.slug {
        target["slug"] = json!(slug);
    }
    let (state, url, stability, error) = match &exposure.status {
        TunnelStatus::Connecting => ("connecting", Value::Null, Value::Null, Value::Null),
        TunnelStatus::Ready { url, stability } => {
            ("ready", json!(url), json!(stability), Value::Null)
        }
        TunnelStatus::Closed => ("closed", Value::Null, Value::Null, Value::Null),
        TunnelStatus::Error { message } => ("error", Value::Null, Value::Null, json!(message)),
    };
    let time = |t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339();
    json!({"id":exposure.id,"providerId":exposure.scope.profile,"target":target,
        "state":state,"url":url,"stability":stability,"detail":null,"error":error,
        "createdAt":time(exposure.created),"updatedAt":time(exposure.updated)})
}

#[derive(Default)]
pub(super) struct Socket {
    observing: Option<Observation>,
}

struct Observation {
    id: String,
    receiver: ExposureObserver,
    seen: BTreeMap<String, (u64, u8)>,
}

fn bounded(value: &Value, max: usize, empty: bool) -> Result<&str> {
    let text = value.as_str().context("expected a string")?;
    ensure!(
        (empty || !text.is_empty()) && text.len() <= max && !text.chars().any(char::is_control),
        "invalid string"
    );
    Ok(text)
}

fn optional(request: &Value, key: &str, empty: bool) -> Result<Option<String>> {
    request
        .get(key)
        .map(|v| bounded(v, 256, empty).map(str::to_owned))
        .transpose()
}

fn error(kind: &str, request: &Value, code: &str) -> Value {
    let message = match code {
        "invalid_request" => "Invalid tunnel exposure request.",
        "busy" => "Tunnel profile is already in use or is busy.",
        _ => "Tunnel exposure unavailable. Check the approved profile and local access.",
    };
    session_frame(
        "rpc_error",
        json!({"requestId":bounded(&request["requestId"],256,false).unwrap_or_default(),
        "requestType":kind,"code":code,"error":message}),
    )
}

impl Socket {
    pub(super) fn release(&mut self, id: &str) {
        if self
            .observing
            .as_ref()
            .is_some_and(|current| current.id == id)
        {
            self.observing = None;
        }
    }

    pub(super) async fn next(&mut self) -> Result<Exposure, RecvError> {
        match &mut self.observing {
            Some(current) => current.receiver.recv().await,
            None => std::future::pending().await,
        }
    }

    pub(super) async fn deliver(
        &mut self,
        h: &Host,
        principal: &Principal,
        ws: &mut WebSocket,
        changed: Result<Exposure, RecvError>,
    ) -> Result<()> {
        let exposure = match changed {
            Ok(row) => row,
            Err(RecvError::Closed) => {
                self.observing = None;
                return Ok(());
            }
            Err(RecvError::Lagged(_)) => anyhow::bail!("tunnel exposure observation fell behind"),
        };
        let Some(current) = &mut self.observing else {
            return Ok(());
        };
        let cfg = h.config.read().await;
        if !cfg.tunnels.owns_observer(&current.receiver)
            || principal
                .check(h.policy.as_ref(), LIST, &Value::Null)
                .is_err()
        {
            self.observing = None;
            return Ok(());
        }
        if current
            .seen
            .get(&exposure.scope.profile)
            .is_some_and(|rev| *rev >= exposure.revision)
        {
            return Ok(());
        }
        let Ok(access) = binding(h, principal, &cfg, &exposure.scope, CHANGE).await else {
            return Ok(());
        };
        if check(h, principal, LIST, &access).is_err() {
            return Ok(());
        }
        principal.check(h.policy.as_ref(), LIST, &Value::Null)?;
        send(
            ws,
            session_frame(
                CHANGE,
                json!({"subscriptionId":current.id,"exposure":row(&exposure)}),
            ),
        )
        .await?;
        current
            .seen
            .insert(exposure.scope.profile, exposure.revision);
        Ok(())
    }

    pub(super) async fn request(
        &mut self,
        h: &Host,
        principal: &Principal,
        local_owner: bool,
        ws: &mut WebSocket,
        request: &Value,
        size: usize,
    ) -> Result<()> {
        let kind = request["type"].as_str().unwrap_or_default();
        let Ok(id) = bounded(&request["requestId"], 256, false) else {
            return send(ws, error(kind, request, "invalid_request")).await;
        };
        if size > 8192 {
            return send(ws, error(kind, request, "invalid_request")).await;
        }
        if owner(h, principal, local_owner).is_err() {
            return send(ws, error(kind, request, "access_denied")).await;
        }
        match kind {
            LIST => self.list(h, principal, ws, id, request).await,
            OPEN => self.open(h, principal, ws, id, request).await,
            CLOSE => self.close(h, principal, ws, id, request).await,
            _ => unreachable!(),
        }
    }

    async fn list(
        &mut self,
        h: &Host,
        principal: &Principal,
        ws: &mut WebSocket,
        id: &str,
        request: &Value,
    ) -> Result<()> {
        if request
            .get("observe")
            .is_some_and(|value| !value.is_boolean())
        {
            return send(ws, error(LIST, request, "invalid_request")).await;
        }
        if principal
            .check(h.policy.as_ref(), LIST, &Value::Null)
            .is_err()
        {
            return send(ws, error(LIST, request, "access_denied")).await;
        }
        let cfg = h.config.read().await;
        let mut observing = (request["observe"] == true).then(|| Observation {
            id: pilsner_domain::id("sub"),
            receiver: cfg.tunnels.observe_exposures(),
            seen: BTreeMap::new(),
        });
        let mut exposures = Vec::new();
        for exposure in cfg.tunnels.exposures().await {
            if let Ok(access) = binding(h, principal, &cfg, &exposure.scope, LIST).await {
                exposures.push((exposure, access));
            }
        }
        if principal
            .check(h.policy.as_ref(), "connect", &Value::Null)
            .is_err()
            || principal
                .check(h.policy.as_ref(), LIST, &Value::Null)
                .is_err()
        {
            return send(ws, error(LIST, request, "access_denied")).await;
        }
        let mut rows = Vec::new();
        for (exposure, access) in exposures {
            if check(h, principal, LIST, &access).is_ok() {
                rows.push(row(&exposure));
                if let Some(subscription) = &mut observing {
                    subscription
                        .seen
                        .insert(exposure.scope.profile, exposure.revision);
                }
            }
        }
        let mut payload = json!({"requestId":id,"exposures":rows});
        if let Some(subscription) = &observing {
            payload["subscriptionId"] = json!(subscription.id);
        }
        send(ws, session_frame("tunnel.exposures.list.response", payload)).await?;
        if observing.is_some() {
            self.observing = observing;
        }
        Ok(())
    }

    async fn open(
        &self,
        h: &Host,
        principal: &Principal,
        ws: &mut WebSocket,
        id: &str,
        request: &Value,
    ) -> Result<()> {
        let input = (|| -> Result<_> {
            let profile = bounded(&request["providerId"], 256, false)?;
            let host: IpAddr = bounded(&request["host"], 256, false)?.parse()?;
            let port = request["port"]
                .as_u64()
                .and_then(|p| u16::try_from(p).ok())
                .filter(|p| *p > 0)
                .context("invalid port")?;
            optional(request, "id", false)?;
            Ok((
                profile,
                host,
                port,
                optional(request, "label", true)?,
                optional(request, "slug", true)?,
            ))
        })();
        let Ok((profile, ip, port, label, slug)) = input else {
            return send(ws, error(OPEN, request, "invalid_request")).await;
        };
        // Match the archive path's lock order so a workspace cannot be archived between checks and launch.
        let Ok(_ports) = h.script_ports.try_lock() else {
            return send(ws, error(OPEN, request, "busy")).await;
        };
        let cfg = h.config.read().await;
        let Some(scope) = cfg
            .tunnels
            .exposure_scope(profile)
            .filter(|scope| scope.host == ip && scope.port == port)
        else {
            return send(ws, error(OPEN, request, "access_denied")).await;
        };
        let Ok(access) = binding(h, principal, &cfg, &scope, OPEN).await else {
            return send(ws, error(OPEN, request, "access_denied")).await;
        };
        let pending = match cfg
            .tunnels
            .reserve_exposure(&scope, pilsner_domain::id("exp"), label, slug, || {
                check(h, principal, OPEN, &access).is_ok()
            })
            .await
        {
            Ok(pending) => pending,
            Err(TunnelError::Busy) => return send(ws, error(OPEN, request, "busy")).await,
            Err(_) => return send(ws, error(OPEN, request, "access_denied")).await,
        };
        if check(h, principal, OPEN, &access).is_err() {
            return send(ws, error(OPEN, request, "access_denied")).await;
        }
        send(
            ws,
            session_frame(
                "tunnel.exposure.open.response",
                json!({"requestId":id,"exposure":row(&pending.exposure())}),
            ),
        )
        .await?;
        if check(h, principal, OPEN, &access).is_ok() {
            pending.commit();
        }
        Ok(())
    }

    async fn close(
        &self,
        h: &Host,
        principal: &Principal,
        ws: &mut WebSocket,
        id: &str,
        request: &Value,
    ) -> Result<()> {
        let Ok(expected) = bounded(&request["exposureId"], 256, false) else {
            return send(ws, error(CLOSE, request, "invalid_request")).await;
        };
        let cfg = h.config.read().await;
        let mut closed = false;
        if let Some(exposure) = cfg.tunnels.exposure(expected).await {
            let Ok(access) = binding(h, principal, &cfg, &exposure.scope, CLOSE).await else {
                return send(ws, error(CLOSE, request, "access_denied")).await;
            };
            match cfg
                .tunnels
                .close_exposure(&exposure, || check(h, principal, CLOSE, &access).is_ok())
                .await
            {
                Ok(result) => closed = result,
                Err(_) => return send(ws, error(CLOSE, request, "access_denied")).await,
            }
            if binding(h, principal, &cfg, &exposure.scope, CLOSE)
                .await
                .is_err()
            {
                return send(ws, error(CLOSE, request, "access_denied")).await;
            }
        } else if principal
            .check(h.policy.as_ref(), CLOSE, &Value::Null)
            .is_err()
        {
            return send(ws, error(CLOSE, request, "access_denied")).await;
        }
        send(
            ws,
            session_frame(
                "tunnel.exposure.close.response",
                json!({"requestId":id,"exposureId":expected,"closed":closed}),
            ),
        )
        .await
    }
}
