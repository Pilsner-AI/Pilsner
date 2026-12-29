//! Authentication primitives for the hosted Pilsner Remote relay.
//!
//! Tickets authorize an opaque encrypted channel. The relay can validate
//! routing claims and expiry without learning workspace or timeline content.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
};
use thiserror::Error;
use uuid::Uuid;

const DOMAIN: &[u8] = b"pilsner-remote-ticket-v1\0";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RemoteTicketClaims {
    pub ticket_id: String,
    pub account_id: String,
    pub device_id: String,
    pub channel_id: String,
    pub audience: String,
    pub issued_at: u64,
    pub expires_at: u64,
    #[serde(default)]
    pub scopes: Vec<String>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TicketError {
    #[error("malformed remote ticket")]
    Malformed,
    #[error("remote ticket signature is invalid")]
    InvalidSignature,
    #[error("remote ticket audience is invalid")]
    WrongAudience,
    #[error("remote ticket is expired or not yet valid")]
    Expired,
    #[error("remote ticket claims are invalid")]
    InvalidClaims,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum RemoteRouterError {
    #[error("remote device is not registered")]
    UnknownDevice,
    #[error("remote device has been revoked")]
    RevokedDevice,
    #[error("remote ticket has already been used")]
    TicketReplay,
    #[error("remote channel is not available")]
    UnknownChannel,
    #[error("remote channel queue is full")]
    QueueFull,
    #[error("remote device rate limit exceeded")]
    RateLimited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RemoteChannelHandle {
    channel_id: Uuid,
}

#[derive(Debug)]
struct ChannelState {
    account_id: String,
    device_id: String,
    queue: VecDeque<Vec<u8>>,
    sent: u32,
}

#[derive(Debug, Clone)]
pub struct RemoteChannelRouter {
    inner: Arc<Mutex<RouterState>>,
    queue_capacity: usize,
    max_frames_per_window: u32,
}

#[derive(Debug, Default)]
struct RouterState {
    devices: HashMap<(String, String), bool>,
    used_tickets: HashSet<String>,
    channels: HashMap<Uuid, ChannelState>,
}

impl RemoteChannelRouter {
    pub fn new(queue_capacity: usize, max_frames_per_window: u32) -> Self {
        Self {
            inner: Arc::new(Mutex::new(RouterState::default())),
            queue_capacity: queue_capacity.max(1),
            max_frames_per_window: max_frames_per_window.max(1),
        }
    }

    pub fn register_device(&self, account_id: &str, device_id: &str) {
        self.inner
            .lock()
            .expect("remote router lock")
            .devices
            .insert((account_id.to_owned(), device_id.to_owned()), true);
    }

    pub fn revoke_device(&self, account_id: &str, device_id: &str) -> bool {
        self.inner
            .lock()
            .expect("remote router lock")
            .devices
            .insert((account_id.to_owned(), device_id.to_owned()), false)
            .is_some()
    }

    pub fn open(
        &self,
        authority: &TicketAuthority,
        ticket: &str,
        now: u64,
    ) -> Result<RemoteChannelHandle, RemoteRouterError> {
        let claims = authority
            .verify(ticket, now)
            .map_err(|_| RemoteRouterError::UnknownChannel)?;
        let mut state = self.inner.lock().expect("remote router lock");
        if state.used_tickets.contains(&claims.ticket_id) {
            return Err(RemoteRouterError::TicketReplay);
        }
        match state
            .devices
            .get(&(claims.account_id.clone(), claims.device_id.clone()))
        {
            None => return Err(RemoteRouterError::UnknownDevice),
            Some(false) => return Err(RemoteRouterError::RevokedDevice),
            Some(true) => {}
        }
        state.used_tickets.insert(claims.ticket_id);
        let id = Uuid::new_v4();
        state.channels.insert(
            id,
            ChannelState {
                account_id: claims.account_id,
                device_id: claims.device_id,
                queue: VecDeque::new(),
                sent: 0,
            },
        );
        Ok(RemoteChannelHandle { channel_id: id })
    }

    pub fn forward(
        &self,
        handle: RemoteChannelHandle,
        frame: Vec<u8>,
    ) -> Result<(), RemoteRouterError> {
        let mut state = self.inner.lock().expect("remote router lock");
        let (account_id, device_id) = state
            .channels
            .get(&handle.channel_id)
            .map(|channel| (channel.account_id.clone(), channel.device_id.clone()))
            .ok_or(RemoteRouterError::UnknownChannel)?;
        if !state
            .devices
            .get(&(account_id, device_id))
            .copied()
            .unwrap_or(false)
        {
            return Err(RemoteRouterError::RevokedDevice);
        }
        let channel = state
            .channels
            .get_mut(&handle.channel_id)
            .ok_or(RemoteRouterError::UnknownChannel)?;
        if channel.sent >= self.max_frames_per_window {
            return Err(RemoteRouterError::RateLimited);
        }
        if channel.queue.len() >= self.queue_capacity {
            return Err(RemoteRouterError::QueueFull);
        }
        channel.sent += 1;
        channel.queue.push_back(frame);
        Ok(())
    }

    pub fn drain(
        &self,
        handle: RemoteChannelHandle,
        limit: usize,
    ) -> Result<Vec<Vec<u8>>, RemoteRouterError> {
        let mut state = self.inner.lock().expect("remote router lock");
        let channel = state
            .channels
            .get_mut(&handle.channel_id)
            .ok_or(RemoteRouterError::UnknownChannel)?;
        let count = limit.min(channel.queue.len());
        Ok(channel.queue.drain(..count).collect())
    }
}

#[derive(Debug, Clone)]
pub struct TicketAuthority {
    signing: SigningKey,
    audience: String,
}

impl TicketAuthority {
    pub fn new(signing: SigningKey, audience: impl Into<String>) -> Self {
        Self {
            signing,
            audience: audience.into(),
        }
    }

    pub fn verifying_key(&self) -> VerifyingKey {
        self.signing.verifying_key()
    }

    pub fn issue(
        &self,
        account_id: &str,
        device_id: &str,
        channel_id: &str,
        now: u64,
        lifetime_seconds: u64,
        scopes: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<String, TicketError> {
        if account_id.is_empty()
            || device_id.is_empty()
            || channel_id.is_empty()
            || lifetime_seconds == 0
        {
            return Err(TicketError::InvalidClaims);
        }
        let claims = RemoteTicketClaims {
            ticket_id: format!("rt_{}", Uuid::new_v4().simple()),
            account_id: account_id.into(),
            device_id: device_id.into(),
            channel_id: channel_id.into(),
            audience: self.audience.clone(),
            issued_at: now,
            expires_at: now.saturating_add(lifetime_seconds),
            scopes: scopes.into_iter().map(Into::into).collect(),
        };
        encode_ticket(&claims, &self.signing)
    }

    pub fn verify(&self, ticket: &str, now: u64) -> Result<RemoteTicketClaims, TicketError> {
        verify_ticket(ticket, &self.verifying_key(), &self.audience, now)
    }
}

pub fn encode_ticket(
    claims: &RemoteTicketClaims,
    signing: &SigningKey,
) -> Result<String, TicketError> {
    validate_claims(claims)?;
    let payload = serde_json::to_vec(claims).map_err(|_| TicketError::Malformed)?;
    let encoded = URL_SAFE_NO_PAD.encode(&payload);
    let signature = signing.sign(&signing_bytes(&encoded));
    Ok(format!(
        "{encoded}.{}",
        URL_SAFE_NO_PAD.encode(signature.to_bytes())
    ))
}

pub fn verify_ticket(
    ticket: &str,
    verifying: &VerifyingKey,
    expected_audience: &str,
    now: u64,
) -> Result<RemoteTicketClaims, TicketError> {
    let (payload, signature) = ticket.split_once('.').ok_or(TicketError::Malformed)?;
    if payload.is_empty() || signature.is_empty() {
        return Err(TicketError::Malformed);
    }
    let signature = URL_SAFE_NO_PAD
        .decode(signature)
        .map_err(|_| TicketError::Malformed)?;
    let signature = Signature::from_slice(&signature).map_err(|_| TicketError::Malformed)?;
    verifying
        .verify(&signing_bytes(payload), &signature)
        .map_err(|_| TicketError::InvalidSignature)?;
    let payload = URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|_| TicketError::Malformed)?;
    let claims: RemoteTicketClaims =
        serde_json::from_slice(&payload).map_err(|_| TicketError::Malformed)?;
    validate_claims(&claims)?;
    if claims.audience != expected_audience {
        return Err(TicketError::WrongAudience);
    }
    if now < claims.issued_at || now >= claims.expires_at {
        return Err(TicketError::Expired);
    }
    Ok(claims)
}

fn signing_bytes(payload: &str) -> Vec<u8> {
    [DOMAIN, payload.as_bytes()].concat()
}

fn validate_claims(claims: &RemoteTicketClaims) -> Result<(), TicketError> {
    if claims.ticket_id.is_empty()
        || claims.account_id.is_empty()
        || claims.device_id.is_empty()
        || claims.channel_id.is_empty()
        || claims.audience.is_empty()
        || claims.expires_at <= claims.issued_at
    {
        return Err(TicketError::InvalidClaims);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn authority() -> TicketAuthority {
        TicketAuthority::new(SigningKey::from_bytes(&[7; 32]), "remote-relay")
    }

    #[test]
    fn tickets_round_trip_without_exposing_content_claims() {
        let authority = authority();
        let ticket = authority
            .issue("acct-1", "device-1", "channel-1", 100, 60, ["observe"])
            .unwrap();
        let claims = authority.verify(&ticket, 120).unwrap();
        assert_eq!(claims.account_id, "acct-1");
        assert_eq!(claims.scopes, vec!["observe"]);
        assert!(!ticket.contains("workspace") && !ticket.contains("prompt"));
    }

    #[test]
    fn tickets_fail_closed_for_tampering_audience_and_expiry() {
        let authority = authority();
        let ticket = authority
            .issue(
                "acct-1",
                "device-1",
                "channel-1",
                100,
                60,
                std::iter::empty::<String>(),
            )
            .unwrap();
        let mut bytes = ticket.into_bytes();
        *bytes.last_mut().unwrap() = b'x';
        assert!(matches!(
            authority.verify(&String::from_utf8(bytes).unwrap(), 120),
            Err(TicketError::InvalidSignature | TicketError::Malformed)
        ));
        let claims = RemoteTicketClaims {
            ticket_id: "rt-1".into(),
            account_id: "acct".into(),
            device_id: "device".into(),
            channel_id: "channel".into(),
            audience: "other".into(),
            issued_at: 100,
            expires_at: 200,
            scopes: vec![],
        };
        let ticket = encode_ticket(&claims, &authority.signing).unwrap();
        assert_eq!(
            authority.verify(&ticket, 120),
            Err(TicketError::WrongAudience)
        );
        assert_eq!(
            verify_ticket(&ticket, &authority.verifying_key(), "other", 200),
            Err(TicketError::Expired)
        );
    }

    #[test]
    fn router_forwards_opaque_frames_and_enforces_replay_queue_and_revocation() {
        let authority = authority();
        let router = RemoteChannelRouter::new(1, 1);
        router.register_device("acct-1", "device-1");
        let ticket = authority
            .issue("acct-1", "device-1", "channel-1", 100, 60, ["observe"])
            .unwrap();
        let handle = router.open(&authority, &ticket, 120).unwrap();
        assert_eq!(
            router.open(&authority, &ticket, 120),
            Err(RemoteRouterError::TicketReplay)
        );
        let payload = b"encrypted workspace bytes".to_vec();
        router.forward(handle, payload.clone()).unwrap();
        assert_eq!(
            router.forward(handle, b"second".to_vec()),
            Err(RemoteRouterError::RateLimited)
        );
        assert_eq!(router.drain(handle, 8).unwrap(), vec![payload]);
        router.revoke_device("acct-1", "device-1");
        assert_eq!(
            router.forward(handle, b"after revoke".to_vec()),
            Err(RemoteRouterError::RevokedDevice)
        );
    }
}
