//! Owner-only invitations from the daemon's already configured relay identity.
use super::{Host, session_frame};
use crate::access::{Origin, Principal};
use anyhow::Result;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use pilsner_host_links::{Device, Owner, RelayEndpoint, RelayHost, Scope};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

pub(super) const REQUEST: &str = "daemon.get_pairing_offer.request";
const RESPONSE: &str = "daemon.get_pairing_offer.response";
const UNAVAILABLE: &str = "Pairing invitation unavailable.";
const TTL: Duration = Duration::from_secs(600);
pub(super) const INTERACT_REVIEW: &str = "daemon.interact_pairing.review.request";
pub(super) const INTERACT_CREATE: &str = "daemon.interact_pairing.create.request";
const REVIEW_TTL: Duration = Duration::from_secs(120);

#[derive(Clone)]
pub(crate) struct Issuer {
    owner: Owner,
    relay: RelayEndpoint,
}

impl Issuer {
    pub(crate) fn open(home: &Path, server_id: &str, relay: &str) -> Result<Self> {
        Ok(Self {
            relay: RelayEndpoint::parse(relay)?,
            owner: Owner::open(&home.join("identities/links"), server_id)?,
        })
    }

    pub(crate) fn relay_host(&self) -> RelayHost {
        RelayHost::new(self.owner.clone(), self.relay.clone())
    }

    pub(super) fn relay_fingerprint(&self) -> String {
        URL_SAFE_NO_PAD.encode(Sha256::digest(self.relay.to_string()))
    }

    pub(super) fn allows_interaction(&self, device: &str) -> Result<bool> {
        self.owner.active_with_scope(device, Scope::Interact)
    }

    pub(super) fn devices(&self) -> Result<Vec<Device>> {
        self.owner.devices()
    }

    fn issue(&self) -> Result<String> {
        self.owner.invite(&self.relay, Scope::Observe, TTL)
    }
}

pub(super) fn interact_available(h: &Host, actor: &Principal, local_owner: bool) -> bool {
    authorized(h, actor, local_owner)
        && [INTERACT_REVIEW, INTERACT_CREATE]
            .into_iter()
            .all(|kind| actor.check(h.policy.as_ref(), kind, &Value::Null).is_ok())
}

#[derive(Default)]
pub(super) struct InteractReview(Option<Reviewed>);

struct Reviewed {
    id: String,
    issuer: Weak<Issuer>,
    deadline: Instant,
}

impl InteractReview {
    pub(super) async fn reply(
        &mut self,
        h: &Arc<Host>,
        actor: &Principal,
        local_owner: bool,
        request: &Value,
        len: usize,
    ) -> Value {
        let kind = request["type"].as_str().unwrap_or_default();
        let creating = kind == INTERACT_CREATE;
        let fields = if creating {
            &["type", "requestId", "scope", "serverId", "reviewId"][..]
        } else {
            &["type", "requestId", "scope", "serverId"][..]
        };
        let id = &request["requestId"];
        let result = async {
            anyhow::ensure!(
                len <= 4096
                    && valid_id(id)
                    && request["scope"] == "interact"
                    && request["serverId"] == h.server_id
                    && request
                        .as_object()
                        .is_some_and(|value| value.len() == fields.len()
                            && value.keys().all(|key| fields.contains(&key.as_str()))),
                "Invalid Interact invitation request."
            );
            anyhow::ensure!(interact_available(h, actor, local_owner), "{UNAVAILABLE}");
            let issuer = h
                .pairing_issuer
                .borrow()
                .clone()
                .ok_or_else(|| anyhow::anyhow!("Pairing relay disabled."))?;
            let checked = json!({
                "serverId": h.server_id, "relayOrigin": issuer.relay.origin(), "scope": "interact",
            });
            actor
                .check(h.policy.as_ref(), kind, &checked)
                .map_err(|_| anyhow::anyhow!("{UNAVAILABLE}"))?;
            if !creating {
                let review_id = pilsner_domain::id("pairing-review");
                self.0 = Some(Reviewed {
                    id: review_id.clone(),
                    issuer: Arc::downgrade(&issuer),
                    deadline: Instant::now() + REVIEW_TTL,
                });
                return Ok(json!({
                    "requestId": id, "reviewId": review_id, "serverId": h.server_id,
                    "relayOrigin": issuer.relay.origin(), "scope": "interact",
                    "expiresInMs": REVIEW_TTL.as_millis() as u64,
                }));
            }
            // Consume a matching review on this socket, once, for this configured relay.
            let reviewed = self
                .0
                .take()
                .filter(|review| {
                    request["reviewId"] == review.id
                        && Instant::now() < review.deadline
                        && review
                            .issuer
                            .upgrade()
                            .is_some_and(|current| Arc::ptr_eq(&current, &issuer))
                })
                .ok_or_else(|| {
                    anyhow::anyhow!("Review Interact access again before creating an invitation.")
                })?;
            let current_host = h.clone();
            let current_issuer = issuer.clone();
            let current_actor = actor.clone();
            let checked_for_issue = checked.clone();
            let offer = tokio::task::spawn_blocking(move || {
                anyhow::ensure!(
                    Instant::now() < reviewed.deadline
                        && interact_available(&current_host, &current_actor, local_owner),
                    "{UNAVAILABLE}"
                );
                current_actor.check(
                    current_host.policy.as_ref(),
                    INTERACT_CREATE,
                    &checked_for_issue,
                )?;
                let current = current_host.pairing_issuer.borrow();
                anyhow::ensure!(
                    current
                        .as_ref()
                        .is_some_and(|active| Arc::ptr_eq(active, &current_issuer)),
                    "{UNAVAILABLE}"
                );
                current_issuer
                    .owner
                    .invite(&current_issuer.relay, Scope::Interact, TTL)
            })
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| anyhow::anyhow!("{UNAVAILABLE}"))?;
            anyhow::ensure!(
                interact_available(h, actor, local_owner)
                    && actor
                        .check(h.policy.as_ref(), INTERACT_CREATE, &checked)
                        .is_ok()
                    && h.pairing_issuer
                        .borrow()
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &issuer)),
                "{UNAVAILABLE}"
            );
            Ok(json!({
                "requestId": id, "reviewId": request["reviewId"], "serverId": h.server_id,
                "scope": "interact", "invitation": offer, "expiresInMs": TTL.as_millis() as u64,
            }))
        }
        .await;
        match result {
            Ok(payload) => session_frame(&kind.replace(".request", ".response"), payload),
            Err(error) => session_frame(
                "rpc_error",
                json!({"requestId":id,"requestType":kind,"error":error.to_string()}),
            ),
        }
    }
}

pub(super) fn authorized(h: &Host, actor: &Principal, local_owner: bool) -> bool {
    local_authority(h, actor, local_owner)
        && actor
            .check(h.policy.as_ref(), REQUEST, &Value::Null)
            .is_ok()
}

pub(super) fn local_authority(h: &Host, actor: &Principal, local_owner: bool) -> bool {
    local_owner
        && h.listen.ip().is_loopback()
        && actor.session.is_none()
        && matches!(
            actor.origin,
            Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
        )
        && !*h.stop.borrow()
        && actor
            .check(h.policy.as_ref(), "connect", &Value::Null)
            .is_ok()
}

pub(super) fn valid_id(id: &Value) -> bool {
    id.as_str()
        .is_some_and(|id| !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control))
}

fn response(id: &Value, url: &str, enabled: bool, error: Option<&str>) -> Value {
    session_frame(
        RESPONSE,
        json!({
            "requestId":id, "url":url, "qr":null, "relayEnabled":enabled, "error":error,
        }),
    )
}

pub(super) async fn reply(
    h: &Host,
    actor: &Principal,
    local_owner: bool,
    request: &Value,
) -> Value {
    let id = &request["requestId"];
    if !authorized(h, actor, local_owner)
        || !request.as_object().is_some_and(|fields| {
            fields
                .keys()
                .all(|key| matches!(key.as_str(), "type" | "requestId"))
        })
    {
        return response(id, "", false, Some(UNAVAILABLE));
    }
    let Some(issuer) = h.pairing_issuer.borrow().clone() else {
        return response(id, "", false, None);
    };
    let issuing = issuer.clone();
    let issued = tokio::task::spawn_blocking(move || issuing.issue()).await;
    if !authorized(h, actor, local_owner) {
        return response(id, "", false, Some(UNAVAILABLE));
    }
    if !h
        .pairing_issuer
        .borrow()
        .as_ref()
        .is_some_and(|current| std::sync::Arc::ptr_eq(current, &issuer))
    {
        return response(id, "", false, None);
    }
    match issued {
        Ok(Ok(invitation)) => response(id, &invitation, true, None),
        _ => response(id, "", true, Some(UNAVAILABLE)),
    }
}
