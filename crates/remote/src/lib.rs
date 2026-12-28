//! Authentication primitives for the hosted Pilsner Remote relay.
//!
//! Tickets authorize an opaque encrypted channel. The relay can validate
//! routing claims and expiry without learning workspace or timeline content.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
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
}
