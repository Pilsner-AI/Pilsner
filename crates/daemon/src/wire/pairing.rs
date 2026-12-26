//! Owner-only invitations from the daemon's already configured relay identity.
use super::{Host, session_frame};
use crate::access::{Origin, Principal};
use anyhow::Result;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use pilsner_host_links::{Owner, RelayEndpoint, RelayHost, Scope};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};

pub(super) const REQUEST: &str = "daemon.get_pairing_offer.request";
const RESPONSE: &str = "daemon.get_pairing_offer.response";
const UNAVAILABLE: &str = "Pairing invitation unavailable.";
const TTL: Duration = Duration::from_secs(600);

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

    pub(super) fn allows_prompts(&self, device: &str) -> Result<bool> {
        self.owner.active_with_scope(device, Scope::Interact)
    }

    fn issue(&self) -> Result<String> {
        self.owner.invite(&self.relay, Scope::Observe, TTL)
    }
}

pub(super) fn authorized(h: &Host, actor: &Principal, local_owner: bool) -> bool {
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
        && actor
            .check(h.policy.as_ref(), REQUEST, &Value::Null)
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
